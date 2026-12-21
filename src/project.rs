use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};
use walkdir::WalkDir;

type Reply = Result<Value, String>;
const WRAPPER: &str = if cfg!(windows) {
    "gradlew.bat"
} else {
    "gradlew"
};
const ABIS: [&str; 5] = ["arm64-v8a", "armeabi-v7a", "x86_64", "x86", "riscv64"];

fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(p).unwrap_or_default()
}
fn capture(s: &str, pattern: &str) -> Option<String> {
    Regex::new(pattern)
        .unwrap()
        .captures(s)
        .map(|m| m[1].to_string())
}
fn script(dir: &Path, base: &str) -> String {
    let kotlin = dir.join(format!("{base}.gradle.kts"));
    read(if kotlin.is_file() {
        kotlin
    } else {
        dir.join(format!("{base}.gradle"))
    })
}
fn option<'a>(a: &'a Value, k: &str, default: &'a str) -> &'a str {
    a[k].as_str().unwrap_or(default)
}
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn upper(s: &str) -> String {
    let mut name = s.to_string();
    name.get_mut(..1).unwrap_or_default().make_ascii_uppercase();
    name
}
fn lower(s: &str) -> String {
    let mut name = s.to_string();
    name.get_mut(..1).unwrap_or_default().make_ascii_lowercase();
    name
}

fn discover(project: &Path) -> Result<PathBuf, String> {
    let root = std::path::absolute(project).map_err(|e| e.to_string())?;
    if !root.is_dir() {
        return Err(format!("Not a directory: {}", root.display()));
    }
    for dir in [root.clone(), root.join("android")] {
        if dir.join(WRAPPER).is_file() {
            return Ok(dir);
        }
    }
    let mut wrappers = WalkDir::new(&root)
        .max_depth(7)
        .into_iter()
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(
                    "target"
                        | "node_modules"
                        | "build"
                        | "dist"
                        | "vendor"
                        | "src"
                        | "Library"
                        | "Pods"
                )
            ) && (e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.'))
        })
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && e.file_name() == WRAPPER)
        .take(2)
        .map(|e| e.path().parent().unwrap().to_owned());
    let first=wrappers.next().ok_or_else(||format!("Cannot find {WRAPPER} under {}; pass the Gradle root or generate Android sources first",root.display()))?;
    if let Some(second) = wrappers.next() {
        return Err(format!(
            "Multiple Android projects: {}, {}; pass one Gradle root",
            first.display(),
            second.display()
        ));
    }
    Ok(first)
}

fn options(a: &Value, root: &Path) -> Reply {
    let config = Path::new(option(a, "project", ".")).join(".androidtools.toml");
    let config = if config.exists() {
        config
    } else {
        root.join(".androidtools.toml")
    };
    let mut merged = json!({});
    if config.exists() {
        let text = fs::read_to_string(&config).map_err(|e| e.to_string())?;
        let conf: toml::Value = toml::from_str(&text).map_err(|_| "Invalid .androidtools.toml")?;
        let v = serde_json::to_value(conf).map_err(|e| e.to_string())?;
        if let Some(defaults) = v["project"].as_object() {
            merged = json!(defaults)
        }
        if let Some(name) = a["profile"].as_str() {
            let profile = v["profiles"][name]
                .as_object()
                .ok_or_else(|| format!("Unknown build profile: {name}"))?;
            merged.as_object_mut().unwrap().extend(profile.clone());
        }
        for (key, val) in merged.as_object().unwrap() {
            let valid = match key.as_str() {
                "module" | "variant" | "flavor" | "abi" | "format" => val.is_string(),
                "universal" | "split_abi" | "offline" | "build_cache" => val.is_boolean(),
                "gradle_properties" => val.is_array(),
                _ => false,
            };
            if !valid {
                return Err(format!("Invalid .androidtools.toml option: {key}"));
            }
        }
        merged["profiles"] = json!(
            v["profiles"]
                .as_object()
                .map(|p| p.keys().collect::<Vec<_>>())
                .unwrap_or_default()
        );
    } else if a["profile"].is_string() {
        return Err("Profile requires .androidtools.toml".into());
    }
    merged
        .as_object_mut()
        .unwrap()
        .extend(a.as_object().ok_or("Expected object")?.clone());
    Ok(merged)
}

fn modules(root: &Path, settings: &str) -> BTreeMap<String, PathBuf> {
    let mut dirs = BTreeMap::new();
    let name = Regex::new(r#"['"](:?[\w-]+(?::[\w-]+)*)['"]"#).unwrap();
    for m in Regex::new(r"(?m)\binclude(?:\s*\(([^)]*)\)|[ \t]+([^\n]+))")
        .unwrap()
        .find_iter(settings)
    {
        for n in name.captures_iter(m.as_str()) {
            let id = n[1].trim_start_matches(':');
            let dir = root.join(id.split(':').collect::<PathBuf>());
            if dir.is_dir() {
                dirs.insert(format!(":{id}"), dir);
            }
        }
    }
    if root.join("app").is_dir() {
        dirs.insert(":app".into(), root.join("app"));
    }
    if dirs.is_empty()
        || script(root, "build")
            .lines()
            .any(|l| l.contains("android.application") && !l.contains("apply false"))
    {
        dirs.insert(":".into(), root.to_owned());
    }
    dirs
}

// Inspect only top-level declarations inside the named DSL block.
fn names(s: &str, key: &str) -> Vec<String> {
    let Some(start) = Regex::new(&format!(r"\b{key}\s*\{{")).unwrap().find(s) else {
        return vec![];
    };
    let token=Regex::new(r#"(?:(?:create|register|getByName|named|maybeCreate)\s*\(\s*['"]([\w-]+)['"]\s*\)|([\w-]+))?\s*\{|\}"#).unwrap();
    let mut depth = 1;
    let mut result = Vec::new();
    for m in token.captures_iter(&s[start.end()..]) {
        if &m[0] == "}" {
            depth -= 1;
            if depth == 0 {
                break;
            }
        } else {
            if depth == 1
                && let Some(n) = m.get(1).or_else(|| m.get(2))
                && !matches!(n.as_str(), "all" | "configureEach" | "each")
            {
                result.push(n.as_str().to_owned());
            }
            depth += 1;
        }
    }
    result
}

// Only parsed, non-secret fields are retained. Hash the actual inputs, not just timestamps.
static METADATA: Mutex<Vec<([u8; 32], Value)>> = Mutex::new(Vec::new());
fn metadata(s: &str, versions: &str) -> Value {
    use sha2::{Digest, Sha256};
    let digest: [u8; 32] = Sha256::new()
        .chain_update(s)
        .chain_update([0])
        .chain_update(versions)
        .finalize()
        .into();
    if let Some((_, v)) = METADATA
        .lock()
        .unwrap()
        .iter()
        .find(|(key, _)| key == &digest)
    {
        return v.clone();
    }
    let clean = Regex::new(r"(?ms)/\*.*?\*/|(?m:^[ \t]*//[^\n]*)")
        .unwrap()
        .replace_all(s, "");
    let s = clean.as_ref();
    let text = |key: &str| capture(s, &format!(r#"\b{key}\s*=?\s*['"]([^'"\n$]+)['"]"#));
    let num = |key: &str| {
        capture(s, &format!(r"\b{key}(?:Version)?\s*=?\s*(\d+)\b"))
            .and_then(|v| v.parse::<u32>().ok())
    };
    let flag = |key: &str| {
        capture(s, &format!(r"\b(?:is)?(?i:{key})\s*=?\s*(true|false)\b")).map(|v| v == "true")
    };
    let mut types = vec!["debug".to_string(), "release".to_string()];
    types.extend(names(s, "buildTypes"));
    types.sort();
    types.dedup();
    let flavors = names(s, "productFlavors");
    let variants: Vec<_> = if flavors.is_empty() {
        types.clone()
    } else {
        flavors
            .iter()
            .flat_map(|f| types.iter().map(move |t| format!("{f}{}", upper(t))))
            .collect()
    };
    let split_property = Regex::new(r#"gradleProperty\(\s*['"]abiSplits['"]\s*\)"#)
        .unwrap()
        .is_match(s)
        && s.contains("splits");
    let abi_re = Regex::new(r#"['"](arm64-v8a|armeabi-v7a|x86_64|x86|riscv64)['"]"#).unwrap();
    let mut abis = Vec::new();
    for line in Regex::new(r"(?m)(?:abiFilters|\babis\s*=|\binclude\s*\()[^\n;}]*")
        .unwrap()
        .find_iter(s)
    {
        for abi in abi_re.captures_iter(line.as_str()) {
            if !abis.iter().any(|x| x == &abi[1]) {
                abis.push(abi[1].to_string());
            }
        }
    }
    let compile = num("compileSdk").or_else(|| {
        capture(s, r"compileSdk\s*\{\s*version\s*=\s*release\((\d+)").and_then(|v| v.parse().ok())
    });
    let cmake = capture(s, r#"cmake\s*\{[^}]*?\bversion\s*=?\s*['"]([\w.-]+)['"]"#);
    let value = json!({
        "application_id":text("applicationId"), "version_code":num("versionCode"), "version_name":text("versionName"),
        "min_sdk":num("minSdk"),"target_sdk":num("targetSdk"),"compile_sdk":compile,"minor_api":num("minorApiLevel"),
        "agp":capture(versions,r#"(?:\bagp\s*=|com\.android\.application['"]\)?\s*version)\s*['"]([\d.\w-]+)"#),
        "kotlin":capture(versions,r#"(?:\bkotlin\s*=|org\.jetbrains\.kotlin\.android['"]\)?\s*version)\s*['"]([\d.\w-]+)"#),
        "gradle":capture(versions,r"gradle-([0-9.]+)-(?:bin|all)\.zip"),
        "build_types":types,"flavors":flavors,"variants":variants,"abis":abis,
        "abi_splits":{"property":split_property.then_some("abiSplits"), "enabled":s.contains("splits") && flag("enable")==Some(true),"universal":flag("universalApk")},
        "release_signing_declared":s.contains("signingConfig")&&s.contains("release"),
        "minify":flag("minifyEnabled"),"shrink_resources":flag("shrinkResources"),"proguard":s.contains("proguardFiles"),
        "ndk_version":text("ndkVersion"),"native":s.contains("externalNativeBuild"),"cmake":cmake
    });
    let mut cache = METADATA.lock().unwrap();
    if cache.len() >= 32 {
        cache.remove(0);
    }
    cache.push((digest, value.clone()));
    value
}
fn location(root: &Path) -> (Option<PathBuf>, bool) {
    let local = read(root.join("local.properties"));
    let path = local
        .lines()
        .find_map(|s| s.trim().strip_prefix("sdk.dir="))
        .map(|s| PathBuf::from(s.trim().replace("\\:", ":").replace("\\\\", "\\")));
    let stale = path.as_ref().is_some_and(|p| !p.is_dir());
    let sdk = [
        path,
        env::var_os("ANDROID_HOME").map(PathBuf::from),
        env::var_os("ANDROID_SDK_ROOT").map(PathBuf::from),
        env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Android/Sdk")),
        env::var_os("HOME").map(|p| PathBuf::from(p).join("Android/Sdk")),
    ]
    .into_iter()
    .flatten()
    .find(|p| p.is_dir());
    (sdk, stale)
}
fn framework(root: &Path) -> &'static str {
    let parent = root.parent().unwrap_or(root);
    if root.ends_with("android") {
        if parent.join("pubspec.yaml").exists() {
            return "flutter";
        }
        if ["ts", "json", "js"]
            .iter()
            .any(|ext| parent.join(format!("capacitor.config.{ext}")).exists())
        {
            return "capacitor";
        }
        if read(parent.join("package.json")).contains("\"react-native\"") {
            return "react-native";
        }
    }
    if root.join("unityLibrary").is_dir() {
        return "unity-export";
    }
    "android-gradle"
}
struct Project {
    root: PathBuf,
    dir: PathBuf,
    module: String,
    framework: &'static str,
    args: Value,
    data: Value,
    sdk: Option<PathBuf>,
    warnings: Vec<String>,
}
impl Project {
    fn load(a: &Value) -> Result<Self, String> {
        let root = discover(Path::new(option(a, "project", ".")))?;
        let args = options(a, &root)?;
        let settings = script(&root, "settings");
        let dirs = modules(&root, &settings);
        let applications: Vec<_> = dirs
            .iter()
            .filter(|(_, dir)| script(dir, "build").contains("android.application"))
            .map(|(id, _)| id.as_str())
            .collect();
        let module = if let Some(m) = args["module"].as_str() {
            format!(":{}", m.trim_start_matches(':'))
        } else if applications.len() == 1 {
            applications[0].to_string()
        } else if applications.len() > 1 {
            return Err(format!("Specify module: {}", applications.join(", ")));
        } else if dirs.contains_key(":app") {
            ":app".to_string()
        } else if dirs.len() == 1 {
            dirs.keys().next().unwrap().clone()
        } else {
            return Err("No unique application module; specify module".into());
        };
        let dir = dirs
            .get(&module)
            .ok_or_else(|| format!("Module {module} not found: specify an included module"))?
            .clone();
        let build = script(&dir, "build");
        let versions = [
            settings,
            script(&root, "build"),
            read(root.join("gradle/libs.versions.toml")),
            read(root.join("gradle/wrapper/gradle-wrapper.properties")),
        ]
        .join("\n");
        let mut data = metadata(&build, &versions);
        let framework = framework(&root);
        let mut warnings = Vec::new();
        if framework == "capacitor" {
            warnings.push("Gradle packages the existing web assets; run the project's Android build/sync script first if needed.".into())
        }
        if framework == "react-native" {
            warnings.push(
                "Install JS dependencies and run project-specific preparation before Gradle."
                    .into(),
            )
        }
        if framework == "unity-export" {
            warnings.push(
                "Using exported Android sources only; refresh the Unity export for changed assets."
                    .into(),
            )
        }
        let (sdk, stale) = location(&root);
        if stale {
            warnings.push("local.properties sdk.dir is invalid; check SDK resolution.".into())
        }
        data["applications"] = json!(applications);
        data["modules"] = json!(dirs.keys().collect::<Vec<_>>());
        data["profiles"] = args["profiles"].clone();
        Ok(Self {
            root,
            dir,
            module,
            framework,
            args,
            data,
            sdk,
            warnings,
        })
    }
    fn task(&self, t: &str) -> String {
        format!("{}:{t}", self.module.trim_end_matches(':'))
    }
}

pub fn inspect(a: &Value) -> Reply {
    let p = Project::load(a)?;
    let mut out = p.data.clone();
    out["ok"] = json!(true);
    out["source"] = json!("static");
    out["project"] = json!(p.root);
    out["framework"] = json!(p.framework);
    out["module"] = json!(p.module);
    out["module_dir"] = json!(p.dir);
    out["warnings"] = json!(p.warnings);
    if a["deep"] == true {
        let mut cmd = Command::new(p.root.join(WRAPPER));
        cmd.current_dir(&p.root)
            .args([&p.task("tasks"), "--all", "--console=plain", "-q"]);
        if a["offline"] == true {
            cmd.arg("--offline");
        }
        if let Some(sdk) = p.sdk.as_ref() {
            cmd.env("ANDROID_HOME", sdk);
        }
        let result = crate::bounded::output(&mut cmd, 90)?;
        if !result.status.success() {
            let lines = String::from_utf8_lossy(&result.stderr);
            return Err(format!(
                "Gradle task discovery failed: {}",
                crate::diagnostics::redact(&lines.chars().take(1500).collect::<String>())
            ));
        }
        let lines = String::from_utf8_lossy(&result.stdout);
        let titles: Vec<_> = lines
            .lines()
            .filter_map(|l| l.split_whitespace().next())
            .filter(|s| valid_name(s))
            .collect();
        let tasks: Vec<_> = titles
            .iter()
            .filter(|name| {
                ["assemble", "bundle", "test", "lint"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
                    && !name.ends_with("Test")
                    && !name.contains("Classes")
            })
            .take(100)
            .collect();
        let variants: Vec<_> = titles
            .iter()
            .filter_map(|name| name.strip_prefix("assemble"))
            .filter(|v| {
                !v.is_empty()
                    && !v.ends_with("Test")
                    && titles.contains(&format!("package{v}").as_str())
            })
            .map(lower)
            .collect();
        if !variants.is_empty() {
            out["variants"] = json!(variants);
            out["source"] = json!("gradle-variants+static")
        }
        out["tasks"] = json!(tasks);
    }
    Ok(out)
}

fn installed(dir: PathBuf) -> Vec<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}
pub fn doctor(a: &Value) -> Reply {
    let p = Project::load(a)?;
    let mut warnings = p.warnings;
    let mut errors = Vec::<String>::new();
    let java_home = env::var_os("JAVA_HOME").map(PathBuf::from);
    let java = java_home
        .as_ref()
        .map(|d| d.join("bin/java"))
        .unwrap_or_else(|| "java".into());
    let version = crate::bounded::output(Command::new(java).arg("-version"), 8)
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| capture(&String::from_utf8_lossy(&o.stderr), r#"version "([^"]+)""#));
    if version.is_none() {
        errors.push("No working java; verify JAVA_HOME or PATH".into())
    }
    let java_major = version
        .as_ref()
        .and_then(|s| s.split('.').next()?.parse::<u32>().ok())
        .unwrap_or(0);
    let agp = option(&p.data, "agp", "")
        .split('.')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let gradle: Vec<u32> = option(&p.data, "gradle", "")
        .split('.')
        .filter_map(|v| v.parse().ok())
        .take(2)
        .collect();
    if java_major > 0
        && (java_major < 17 && (agp >= 8 || gradle.first().is_some_and(|&g| g >= 9))
            || java_major < 11 && agp >= 7)
    {
        errors.push("JDK is too old for the Android plugin or Gradle".into())
    }
    if gradle.len() == 2
        && ((java_major >= 21 && gradle.as_slice() < &[8, 5])
            || (java_major >= 17 && gradle.as_slice() < &[7, 3]))
    {
        errors.push("Gradle wrapper is too old for the JDK".into())
    }
    let mut sdk_info = json!(null);
    if let Some(sdk) = &p.sdk {
        let platforms = installed(sdk.join("platforms"));
        let tools = installed(sdk.join("build-tools"));
        let ndk = installed(sdk.join("ndk"));
        let cmake = installed(sdk.join("cmake"));
        if tools.is_empty() {
            errors.push("Missing Android SDK Build Tools".into())
        }
        if let Some(major) = p.data["compile_sdk"].as_u64() {
            let target = if let Some(minor) = p.data["minor_api"].as_u64() {
                format!("android-{major}.{minor}")
            } else {
                format!("android-{major}")
            };
            if !platforms.contains(&target) {
                errors.push(format!("Missing SDK platform {target}"))
            }
        }
        if p.data["native"] == true {
            if ndk.is_empty()
                || p.data["ndk_version"]
                    .as_str()
                    .is_some_and(|v| !ndk.iter().any(|x| x == v))
            {
                warnings
                    .push("Check NDK version; required toolchain not found under SDK/ndk".into())
            }
            if p.data["cmake"]
                .as_str()
                .is_some_and(|v| !cmake.iter().any(|x| x == v))
            {
                warnings.push("Required CMake version not found under SDK/cmake".into())
            }
        }
        let licenses = sdk.join("licenses/android-sdk-license").is_file();
        if !licenses {
            warnings.push("Android SDK license file not found".into())
        }
        sdk_info = json!({"path":sdk,"platforms":platforms,"build_tools":tools,"ndk":ndk,"cmake":cmake,"license_file":licenses});
    } else {
        errors.push("Android SDK not found; set ANDROID_HOME or local.properties sdk.dir".into())
    }
    let free = fs2::available_space(&p.root).ok().map(|b| b / 1024 / 1024);
    if free.is_some_and(|mb| mb < 2048) {
        warnings.push("Less than 2 GiB free on project disk".into())
    }
    if !p.root.join("gradle/wrapper/gradle-wrapper.jar").is_file() {
        warnings.push("Standard wrapper jar not found; check wrapper script".into())
    }
    if p.root.to_string_lossy().len() > 130 && cfg!(windows) {
        warnings.push("Long Windows paths may break native build tools".into())
    }
    if option(a, "variant", "").ends_with("release")
        || option(a, "variant", "").ends_with("Release")
    {
        warnings.push(
            "Release signing availability must be verified against the resulting artifact".into(),
        )
    }
    let gradle_home = env::var_os("GRADLE_USER_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(|h| PathBuf::from(h).join(".gradle"))
        });
    let daemon_registry = gradle_home.is_some_and(|h| {
        h.join("daemon")
            .join(option(&p.data, "gradle", ""))
            .join("registry.bin")
            .exists()
    });
    Ok(
        json!({"ok":errors.is_empty(),"errors":errors,"warnings":warnings,"java_home":java_home,"java":version,"sdk":sdk_info,"free_mib":free,"wrapper":p.root.join(WRAPPER),"gradle":p.data["gradle"],"agp":p.data["agp"],"daemon_registry":daemon_registry,"release_signing_declared":p.data["release_signing_declared"]}),
    )
}
pub fn plan(a: &Value) -> Reply {
    let p = Project::load(a)?;
    let a = &p.args;
    let kind = option(a, "variant", "debug");
    let flavor = option(a, "flavor", "");
    if !valid_name(kind) || (!flavor.is_empty() && !valid_name(flavor)) {
        return Err("Invalid variant or flavor".into());
    }
    let variant = if flavor.is_empty() {
        lower(kind)
    } else {
        format!("{}{}", lower(flavor), upper(kind))
    };
    if p.data["flavors"].as_array().is_some_and(|f| !f.is_empty())
        && p.data["build_types"]
            .as_array()
            .unwrap()
            .contains(&json!(variant))
        && a["check"].is_null()
    {
        return Err(format!(
            "Specify a flavor or complete variant. Detected flavors: {}",
            p.data["flavors"]
        ));
    }
    let format = option(a, "format", "apk");
    let check = option(a, "check", "");
    if !matches!(format, "apk" | "aab") {
        return Err("format must be apk or aab".into());
    }
    let abi = a["abi"].as_str();
    let abis = p.data["abis"].as_array().unwrap();
    if let Some(abi) = abi
        && (!ABIS.contains(&abi) || (!abis.is_empty() && !abis.contains(&json!(abi))))
    {
        return Err(format!(
            "Unsupported ABI {abi}; declared: {}",
            p.data["abis"]
        ));
    }
    let flutter = p.framework == "flutter" && check.is_empty();
    let properties = a["gradle_properties"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let prop_split = properties.contains(&json!("abiSplits"));
    let split_requested = a["split_abi"] == true || prop_split;
    let split = split_requested
        || (abi.is_some() && abis.len() != 1)
        || (format == "apk" && p.data["abi_splits"]["enabled"] == true);
    let universal = a["universal"] == true;
    if (format == "aab" && (abi.is_some() || universal || split_requested))
        || (universal && (abi.is_some() || split_requested || abis.len() == 1))
    {
        return Err("Incompatible ABI options: choose a split, single-ABI, or universal APK; AAB uses project defaults".into());
    }
    let mut args = Vec::<String>::new();
    let mut cwd = p.root.clone();
    let mut program = p.root.join(WRAPPER);
    let mut output_dir = p.dir.join("build/outputs");
    if flutter {
        if ["clean", "offline", "build_cache", "performance"]
            .iter()
            .any(|&key| a[key] == true)
            || !properties.is_empty()
        {
            return Err("Flutter build does not accept Gradle-only options".into());
        }
        if !matches!(kind, "debug" | "release" | "profile") {
            return Err("Flutter expects debug, release or profile and optional flavor".into());
        }
        cwd = p.root.parent().unwrap().to_owned();
        program = if cfg!(windows) {
            "flutter.bat"
        } else {
            "flutter"
        }
        .into();
        args.extend([
            "build".into(),
            if format == "apk" { "apk" } else { "appbundle" }.into(),
            format!("--{kind}"),
        ]);
        if !flavor.is_empty() {
            args.extend(["--flavor".into(), flavor.into()]);
        }
        if split {
            args.push("--split-per-abi".into())
        }
        if let Some(abi) = abi {
            let platform = match abi {
                "arm64-v8a" => "android-arm64",
                "armeabi-v7a" => "android-arm",
                "x86_64" => "android-x64",
                _ => return Err("Unsupported Flutter ABI".into()),
            };
            args.push(format!("--target-platform={platform}"))
        }
        output_dir = cwd.join("build/app/outputs");
    } else {
        let variant_task = upper(&variant);
        let task = match check {
            "" => format!(
                "{}{variant_task}",
                if format == "aab" {
                    "bundle"
                } else {
                    "assemble"
                }
            ),
            "compile" => format!("compile{variant_task}Sources"),
            "resources" => format!("process{variant_task}Resources"),
            "lint" => format!("lint{variant_task}"),
            "test" => format!("test{variant_task}UnitTest"),
            "validate" => "check".into(),
            "dependencies" => "dependencies".into(),
            "insight" => "dependencyInsight".into(),
            _ => return Err("Invalid check".into()),
        };
        if a["clean"] == true {
            args.push(p.task("clean"))
        }
        args.push(p.task(&task));
        if matches!(check, "dependencies" | "insight") {
            let config = a["configuration"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| format!("{variant}RuntimeClasspath"));
            if !valid_name(&config) || config.starts_with('-') {
                return Err("Invalid configuration".into());
            }
            args.extend(["--configuration".into(), config]);
            if check == "insight" {
                let dep = option(a, "dependency", "");
                if dep.is_empty()
                    || dep.starts_with('-')
                    || !dep
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b))
                {
                    return Err("Invalid dependency".into());
                }
                args.extend(["--dependency".into(), dep.into()]);
            }
        }
        args.push("--console=plain".into());
        if a["performance"] == true {
            args.push("--profile".into())
        }
        if a["offline"] == true {
            args.push("--offline".into())
        }
        if let Some(cache) = a["build_cache"].as_bool() {
            args.push(
                if cache {
                    "--build-cache"
                } else {
                    "--no-build-cache"
                }
                .into(),
            )
        }
        for prop in properties {
            let name = prop
                .as_str()
                .filter(|s| valid_name(s))
                .ok_or("Use non-secret flag names only in gradle_properties")?;
            args.push(format!("-P{name}"))
        }
        if split && p.data["abi_splits"]["enabled"] != true && !prop_split {
            if p.data["abi_splits"]["property"] != "abiSplits" {
                return Err("No known split-ABI mechanism; configure the project's splits or use a project profile".into());
            }
            args.push("-PabiSplits".into())
        }
        if universal && split && p.data["abi_splits"]["universal"] != true {
            return Err("Project splits do not produce a universal APK".into());
        }
    }
    let mut result = json!({"ok":true,"cwd":cwd,"program":program,"args":args,"module":p.module,
        "module_dir":p.dir,"output_dir":output_dir,"framework":p.framework,"variant":variant,"format":format,"abi":abi,
        "abis":abis,"split_abi":split&&!universal,"universal":universal,"check":a["check"],
        "sdk_dir":p.sdk,"java_home":env::var_os("JAVA_HOME").map(PathBuf::from),"warnings":p.warnings});
    for key in [
        "unsigned",
        "package",
        "version_code",
        "certificate_sha256",
        "configuration",
        "dependency",
        "performance",
    ] {
        if let Some(value) = a.get(key) {
            result[key] = value.clone()
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_plan_and_abi_guards() {
        let root = env::temp_dir().join(format!(
            "atools-project-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("app");
        fs::create_dir_all(&dir).unwrap();
        fs::write(root.join(WRAPPER), "").unwrap();
        fs::write(root.join(".androidtools.toml"),"[project]\nmodule=':app'\n[profiles.dist]\nvariant='release'\ngradle_properties=['abiSplits']").unwrap();
        let build = r#"
   plugins { alias(libs.plugins.android.application) }
   val abis = listOf("arm64-v8a", "x86_64")
   val split = providers.gradleProperty("abiSplits").isPresent
   android {
     compileSdk { version = release(37) { minorApiLevel = 2 } }
     splits { abi { isEnable = split } }
     buildTypes { release {} create("profile") { initWith(getByName("debug")) } }
     productFlavors { demo {} paid {} }
   }
   "#;
        fs::write(dir.join("build.gradle.kts"), build).unwrap();
        let d = inspect(&json!({"project":root})).unwrap();
        assert_eq!(d["compile_sdk"], 37);
        assert_eq!(d["minor_api"], 2);
        assert_eq!(d["abis"], json!(["arm64-v8a", "x86_64"]));
        assert_eq!(d["flavors"], json!(["demo", "paid"]));
        assert!(
            d["variants"]
                .as_array()
                .unwrap()
                .contains(&json!("paidProfile"))
        );
        let p = plan(&json!({"project":root,"profile":"dist","flavor":"paid"})).unwrap();
        assert_eq!(
            p["args"],
            json!([":app:assemblePaidRelease", "--console=plain", "-PabiSplits"])
        );
        for req in [
            json!({"project":root,"flavor":"demo","abi":"x86"}),
            json!({"project":root,"variant":"debug&whoami"}),
            json!({"project":root,"flavor":"paid","format":"aab","split_abi":true}),
        ] {
            assert!(plan(&req).is_err());
        }
        fs::write(
            dir.join("build.gradle.kts"),
            "android { ndk { abiFilters += \"arm64-v8a\" } }",
        )
        .unwrap();
        let p = plan(&json!({"project":root,"abi":"arm64-v8a","performance":true})).unwrap();
        assert_eq!(
            p["args"],
            json!([":app:assembleDebug", "--console=plain", "--profile"])
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
