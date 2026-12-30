use crate::bounded::output;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::Command,
    time::UNIX_EPOCH,
};
use walkdir::WalkDir;

type Sizes = BTreeMap<String, i64>;

fn directory(a: &Value, key: &str, var: &str) -> Option<PathBuf> {
    a[key]
        .as_str()
        .map(PathBuf::from)
        .or_else(|| env::var_os(var).map(PathBuf::from))
}
fn java(a: &Value, name: &str) -> Command {
    let mut cmd = Command::new(
        directory(a, "java_home", "JAVA_HOME")
            .map_or_else(|| PathBuf::from(name), |p| p.join("bin").join(name)),
    );
    if name != "java" {
        cmd.arg("-J-Duser.language=en");
    }
    cmd
}
/// Locate installed Android SDK Build-Tools with AAPT2.
pub fn sdk_build_tools(sdk: Option<&Path>) -> Option<PathBuf> {
    if let Some(sdk) = sdk {
        return build_tools_at(sdk);
    }
    let portable = env::var_os("SystemDrive").map(|p| {
        let mut drive = p;
        drive.push(r"\Android\Sdk");
        PathBuf::from(drive)
    });
    [
        env::var_os("ANDROID_HOME").map(PathBuf::from),
        env::var_os("ANDROID_SDK_ROOT").map(PathBuf::from),
        env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Android/Sdk")),
        env::var_os("HOME").map(|p| PathBuf::from(p).join("Android/Sdk")),
        portable,
    ]
    .into_iter()
    .flatten()
    .find_map(|sdk| build_tools_at(&sdk))
}

fn build_tools_at(sdk: &Path) -> Option<PathBuf> {
    fs::read_dir(sdk.join("build-tools"))
        .ok()?
        .flatten()
        .map(|d| d.path())
        .filter(|p| {
            p.join(format!("aapt2{}", env::consts::EXE_SUFFIX))
                .is_file()
        })
        .max_by_key(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .split('.')
                .map(|s| s.parse::<u32>().unwrap_or(0))
                .collect::<Vec<_>>()
        })
}
fn run(cmd: &mut Command) -> Result<String, String> {
    let o = output(cmd, 120)?;
    if !o.status.success() {
        return Err(format!(
            "{} failed ({})",
            cmd.get_program().to_string_lossy(),
            o.status
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}
fn fingerprint(s: &str) -> String {
    s.replace(':', "").trim().to_ascii_lowercase()
}
fn manifest(v: &mut Value, text: &str, bundle: bool) {
    let mut permissions = BTreeSet::new();
    if bundle {
        for c in Regex::new(r#"(?:android:)?(\w+)="([^"]*)""#)
            .unwrap()
            .captures_iter(text)
        {
            let k = match &c[1] {
                "package" => "package",
                "versionName" => "version_name",
                "versionCode" => "version_code",
                "minSdkVersion" => "min_sdk",
                "targetSdkVersion" => "target_sdk",
                _ => continue,
            };
            if v[k].is_null() {
                v[k] = json!(&c[2]);
            }
        }
        for c in Regex::new(r#"<uses-permission\b[^>]*android:name="([^"]+)""#)
            .unwrap()
            .captures_iter(text)
        {
            permissions.insert(c[1].to_string());
        }
        v["debuggable"] = json!(text.contains("android:debuggable=\"true\""));
    } else {
        let header = text
            .lines()
            .find(|l| l.starts_with("package:"))
            .unwrap_or_default();
        for c in Regex::new(r"(\w+)='([^']*)'")
            .unwrap()
            .captures_iter(header)
        {
            let k = match &c[1] {
                "name" => "package",
                "versionName" => "version_name",
                "versionCode" => "version_code",
                "split" => "split",
                _ => continue,
            };
            v[k] = json!(&c[2]);
        }
        for l in text.lines() {
            let Some(s) = l.split('\'').nth(1) else {
                continue;
            };
            match l.split(':').next().unwrap_or_default() {
                "minSdkVersion" | "sdkVersion" => v["min_sdk"] = json!(s),
                "targetSdkVersion" => v["target_sdk"] = json!(s),
                key if key.starts_with("uses-permission") => {
                    permissions.insert(s.to_owned());
                }
                _ => {}
            }
        }
        v["debuggable"] = json!(text.lines().any(|l| l == "application-debuggable"));
    }
    v["permissions"] = json!(permissions);
}
fn apk(v: &mut Value, a: &Value, p: &Path) -> Result<(), String> {
    let bt = sdk_build_tools(a["sdk_dir"].as_str().map(Path::new))
        .ok_or("Android SDK build-tools unavailable; set ANDROID_HOME")?;
    let badging = run(Command::new(bt.join("aapt2"))
        .args(["dump", "badging"])
        .arg(p))?;
    manifest(v, &badging, false);
    if v["package"].is_null() {
        return Err("missing APK package".into());
    }
    v["aligned"] = json!(
        output(
            Command::new(bt.join("zipalign")).args(["-c", "4"]).arg(p),
            120
        )?
        .status
        .success()
    );
    let o = output(
        java(a, "java")
            .arg("-jar")
            .arg(bt.join("lib/apksigner.jar"))
            .args(["verify", "--verbose", "--print-certs"])
            .arg(p),
        120,
    )?;
    let text = String::from_utf8_lossy(&o.stdout);
    let err = String::from_utf8_lossy(&o.stderr);
    if !o.status.success() && !err.contains("DOES NOT VERIFY") && !text.contains("DOES NOT VERIFY")
    {
        return Err("apksigner unavailable or failed to read APK".into());
    }
    v["signed"] = json!(o.status.success());
    if o.status.success() {
        let schemes: Vec<_> = text
            .lines()
            .filter(|l| l.starts_with("Verified using v") && l.ends_with(": true"))
            .filter_map(|l| l.split_whitespace().nth(2))
            .collect();
        v["schemes"] = json!(schemes);
        v["debug_certificate"] = json!(
            text.lines()
                .any(|l| l.contains("certificate DN:") && l.contains("CN=Android Debug"))
        );
        if let Some(s) = text
            .lines()
            .find_map(|l| l.strip_prefix("Signer #1 certificate SHA-256 digest: "))
        {
            v["certificate_sha256"] = json!(fingerprint(s));
        }
    } else {
        v["unsigned_detected"] =
            json!(err.contains("Missing META-INF/MANIFEST.MF") || err.contains("No signatures"));
    }
    Ok(())
}
fn aab(v: &mut Value, a: &Value, p: &Path) -> Result<(), String> {
    let o = output(
        java(a, "jarsigner").args(["-verify", "-strict"]).arg(p),
        120,
    )?;
    let text = String::from_utf8_lossy(&o.stdout);
    // Jarsigner reports self-signed Android keys as untrusted (4); never accept unsigned entries (16).
    let signed = matches!(o.status.code(), Some(0 | 4)) && text.contains("jar verified");
    v["signed"] = json!(signed);
    if signed {
        let cert = run(java(a, "keytool").args(["-printcert", "-jarfile"]).arg(p))?;
        if let Some(s) = cert.lines().find_map(|l| l.trim().strip_prefix("SHA256: ")) {
            v["certificate_sha256"] = json!(fingerprint(s));
        }
        v["debug_certificate"] = json!(cert.contains("CN=Android Debug"));
    } else {
        v["unsigned_detected"] = json!(text.contains("jar is unsigned"));
    }
    let bundletool = env::var_os("BUNDLETOOL_JAR")
        .map(PathBuf::from)
        .or_else(|| {
            let jar = env::current_exe()
                .ok()?
                .with_file_name("bundletool-all.jar");
            jar.is_file().then_some(jar)
        });
    if let Some(jar) = bundletool {
        let arg = format!("--bundle={}", p.display());
        run(java(a, "java")
            .arg("-jar")
            .arg(&jar)
            .args(["validate", &arg]))?;
        let xml = run(java(a, "java")
            .arg("-jar")
            .arg(jar)
            .args(["dump", "manifest", &arg]))?;
        manifest(v, &xml, true);
        v["bundle_validated"] = json!(true);
    } else {
        v["note"] =
            json!("Set BUNDLETOOL_JAR to bundletool-all.jar for validation and manifest checks");
    }
    Ok(())
}
fn inspect(a: &Value, p: &Path) -> Result<(Value, Sizes), String> {
    let p = std::path::absolute(p).map_err(|e| e.to_string())?;
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "apk" | "aab") {
        return Err("expected .apk or .aab".into());
    }
    let mut file = File::open(&p).map_err(|e| e.to_string())?;
    let before = file.metadata().map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut sizes = Sizes::new();
    let mut libs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name();
        sizes.insert(name.into(), entry.compressed_size() as i64);
        let relative = if ext == "aab" {
            name.split_once('/').map(|(_, r)| r).unwrap_or_default()
        } else {
            name
        };
        if let Some((abi, lib)) = relative
            .strip_prefix("lib/")
            .and_then(|l| l.split_once('/'))
            && lib.ends_with(".so")
        {
            libs.entry(abi.to_string())
                .or_default()
                .insert(lib.to_string());
        }
    }
    let mut v = json!({"path":p,"size_bytes":before.len(),"sha256":format!("{:x}",hash.finalize()),"format":ext,"abis":libs.keys().collect::<Vec<_>>(),"native_libraries":libs});
    if ext == "apk" {
        if !sizes.contains_key("AndroidManifest.xml") {
            return Err("missing APK manifest".into());
        }
        apk(&mut v, a, &p)?;
    } else {
        if !sizes.contains_key("base/manifest/AndroidManifest.xml")
            || !sizes.contains_key("BundleConfig.pb")
        {
            return Err("invalid AAB structure".into());
        }
        aab(&mut v, a, &p)?;
    }
    let after = fs::metadata(&p).map_err(|e| e.to_string())?;
    if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
        return Err("artifact changed during inspection".into());
    }
    if let (Some(start), Some(time)) = (
        a["started_ms"].as_u64(),
        before
            .modified()
            .ok()
            .and_then(|m| m.duration_since(UNIX_EPOCH).ok()),
    ) {
        v["pre_existing"] = json!(time.as_millis() < start as u128);
    }
    Ok((v, sizes))
}

fn outputs(a: &Value) -> PathBuf {
    if let Some(s) = a["output_dir"].as_str() {
        return PathBuf::from(s);
    }
    let module = a["module_dir"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let root = Path::new(a["project"].as_str().unwrap_or("."));
            let app = root.join(
                a["module"]
                    .as_str()
                    .unwrap_or("app")
                    .trim_start_matches(':')
                    .replace(':', "/"),
            );
            if app.is_dir() {
                app
            } else {
                root.to_path_buf()
            }
        });
    module.join("build/outputs")
}

fn list(a: &Value, build: bool) -> Result<BTreeMap<PathBuf, Value>, String> {
    let root = outputs(a);
    let variant = a["variant"].as_str().unwrap_or_default();
    let format = a["format"].as_str().unwrap_or_default();
    let mut paths = BTreeMap::new();
    for e in WalkDir::new(&root).max_depth(8) {
        let entry = e.map_err(|e| e.to_string())?;
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        let local = p.strip_prefix(&root).unwrap();
        if p.file_name().is_some_and(|n| n == "output-metadata.json")
            && format != "aab"
            && local.starts_with("apk")
            && build
        {
            let m: Value = serde_json::from_slice(&fs::read(p).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            if !m["variantName"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(variant))
            {
                continue;
            }
            for item in m["elements"]
                .as_array()
                .ok_or("missing APK output metadata elements")?
            {
                let name = item["outputFile"]
                    .as_str()
                    .ok_or("missing APK outputFile")?;
                if Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name)
                    || !name.ends_with(".apk")
                {
                    return Err("invalid APK output filename".into());
                }
                let filter = item["filters"]
                    .as_array()
                    .and_then(|f| f.iter().find(|x| x["filterType"] == "ABI"))
                    .and_then(|x| x["value"].as_str());
                if filter.is_some()
                    && (a["universal"] == true
                        || a["abi"]
                            .as_str()
                            .is_some_and(|s| !s.is_empty() && Some(s) != filter))
                {
                    continue;
                }
                if filter.is_none() && a["split_abi"] == true && item["type"] == "UNIVERSAL" {
                    continue;
                }
                paths.insert(p.with_file_name(name),json!({"package":m["applicationId"],"version_code":item["versionCode"],"abi":filter}));
            }
            continue;
        }
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or_default();
        if !matches!(ext, "apk" | "aab") || !format.is_empty() && ext != format {
            continue;
        }
        if build && (ext == "apk" || !local.starts_with("bundle")) {
            continue;
        }
        let dir = local.parent().unwrap();
        let key = dir
            .iter()
            .skip(1)
            .map(|s| s.to_string_lossy())
            .collect::<String>();
        if variant.is_empty() || variant.eq_ignore_ascii_case(&key) {
            paths.insert(p.to_path_buf(), Value::Null);
        }
    }
    // Flutter copies APKs to flutter-apk without an AGP output-metadata.json.
    if build && paths.is_empty() && format == "apk" && root.ends_with("build/app/outputs") {
        let slug = Regex::new("([a-z])([A-Z])")
            .unwrap()
            .replace_all(variant, "$1-$2")
            .to_lowercase();
        for e in fs::read_dir(root.join("flutter-apk"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if name.ends_with(&format!("-{slug}.apk"))
                && a["abi"].as_str().is_none_or(|abi| name.contains(abi))
            {
                paths.insert(e.path(), Value::Null);
            }
        }
    }
    Ok(paths.into_iter().collect())
}
fn mismatches(a: &Value, v: &Value) -> Vec<&'static str> {
    let mut problems = Vec::new();
    if !a["package"].is_null() && a["package"] != v["package"] {
        problems.push("package mismatch");
    }
    if !a["format"].is_null() && a["format"] != v["format"] {
        problems.push("format mismatch");
    }
    if let Some(code) = a["version_code"].as_u64()
        && v["version_code"] != code.to_string()
    {
        problems.push("version code mismatch");
    }
    let abis = v["abis"].as_array().unwrap();
    if let Some(abi) = a["abi"].as_str().filter(|s| !s.is_empty())
        && (abis.len() != 1 || abis[0] != abi)
    {
        problems.push("requested ABI not isolated");
    }
    problems
}
fn verify(a: &Value, v: &mut Value, release: bool) {
    let mut problems = mismatches(a, v);
    if v["signed"] != true && !(a["unsigned"] == true && v["unsigned_detected"] == true && !release)
    {
        problems.push("signature not verified");
    }
    if let Some(expected) = a["certificate_sha256"].as_str() {
        let matched = v["certificate_sha256"] == fingerprint(expected);
        v["certificate_matched"] = json!(matched);
        if !matched {
            problems.push("certificate mismatch");
        }
    }
    let abis = v["abis"].as_array().unwrap();
    if a["split_abi"] == true && abis.len() != 1 {
        problems.push("expected per-ABI APK");
    }
    if a["universal"] == true {
        if !v["split"].is_null() {
            problems.push("split is not universal");
        }
        if let Some(expected) = a["abis"].as_array().filter(|s| !s.is_empty()) {
            if expected.iter().any(|x| !abis.contains(x)) {
                problems.push("missing expected ABI");
            }
        } else if !abis.is_empty() {
            problems.push("cannot confirm universal coverage without expected ABIs");
        }
    }
    if release
        || a["variant"]
            .as_str()
            .is_some_and(|s| s.to_lowercase().ends_with("release"))
    {
        if v["debuggable"] == true || v["debug_certificate"] == true {
            problems.push("debuggable or debug-signed release");
        }
        if v["aligned"] == false {
            problems.push("APK not zip aligned");
        }
    }
    if release && v["format"] == "aab" && v["bundle_validated"] != true {
        problems.push("bundletool validation missing");
    }
    v["ok"] = json!(problems.is_empty());
    if !problems.is_empty() {
        v["issues"] = json!(problems);
    }
}
fn compact(a: &Value, v: &mut Value) {
    if a["detail"] != "full" {
        for field in ["permissions", "native_libraries"] {
            if let Some(data) = v.as_object_mut().unwrap().remove(field) {
                v[format!("{field}_count")] = json!(match data {
                    Value::Array(items) => items.len(),
                    Value::Object(items) => items
                        .values()
                        .filter_map(Value::as_array)
                        .map(Vec::len)
                        .sum(),
                    _ => 0,
                });
            }
        }
    }
}
pub fn verify_build(a: &Value) -> Result<Value, String> {
    let paths = list(a, true)?;
    if paths.is_empty() {
        return Err("no matching artifact: check variant and output metadata".into());
    }
    if paths.len() > 1 && a["split_abi"] != true {
        return Err("ambiguous variant outputs; inspect artifacts explicitly".into());
    }
    let mut artifacts = Vec::new();
    for (path, metadata) in paths {
        if path.is_symlink() {
            return Err("build artifact must not be a symlink".into());
        }
        let (mut v, _) = inspect(a, &path)?;
        let issues = mismatches(&metadata, &v);
        if !issues.is_empty() {
            return Err(format!(
                "APK did not match AGP output metadata: {}",
                issues.join(", ")
            ));
        }
        verify(a, &mut v, false);
        compact(a, &mut v);
        artifacts.push(v);
    }
    let mut ok = artifacts.iter().all(|v| v["ok"] == true);
    let mut missing = Vec::new();
    if a["split_abi"] == true
        && a["abi"].as_str().is_none_or(str::is_empty)
        && let Some(expected) = a["abis"].as_array()
    {
        for abi in expected {
            if !artifacts.iter().any(|v| v["abis"][0] == *abi) {
                missing.push(abi);
                ok = false;
            }
        }
    }
    let root = outputs(a);
    let mut reports = Vec::new();
    for dir in ["mapping", "native-debug-symbols"] {
        for e in WalkDir::new(
            root.join(dir)
                .join(a["variant"].as_str().unwrap_or_default()),
        )
        .max_depth(2)
        .into_iter()
        .flatten()
        {
            if e.file_type().is_file() {
                reports.push(e.path().to_owned());
            }
        }
    }
    Ok(json!({"ok":ok,"artifacts":artifacts,"missing_abis":missing,"reports":reports}))
}
pub fn artifact(a: &Value) -> Result<Value, String> {
    let action = a["action"].as_str().unwrap_or("inspect");
    if action == "list" {
        return Ok(json!({"ok":true,"artifacts":list(a,false)?.into_keys().collect::<Vec<_>>()}));
    }
    let (mut v, old) = inspect(a, Path::new(a["path"].as_str().ok_or("path required")?))?;
    match action {
        "inspect" => v["ok"] = json!(true),
        "verify" | "release" => verify(a, &mut v, action == "release"),
        "diff" => {
            let (other, new) = inspect(a, Path::new(a["other"].as_str().ok_or("other required")?))?;
            let mut changes: Vec<_> = old
                .keys()
                .chain(new.keys())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(|k| {
                    (
                        k,
                        new.get(k).copied().unwrap_or_default()
                            - old.get(k).copied().unwrap_or_default(),
                    )
                })
                .filter(|(_, n)| *n != 0)
                .collect();
            changes.sort_by_key(|(_, n)| std::cmp::Reverse(n.abs()));
            changes.truncate(a["limit"].as_u64().unwrap_or(10).min(100) as usize);
            let mut fields = json!({});
            for k in [
                "size_bytes",
                "package",
                "version_name",
                "version_code",
                "permissions",
                "abis",
                "native_libraries",
                "certificate_sha256",
                "signed",
                "debuggable",
                "min_sdk",
                "target_sdk",
            ] {
                if v[k] != other[k] {
                    fields[k] = json!({"before":v[k],"after":other[k]});
                }
            }
            return Ok(
                json!({"ok":true,"changes":fields,"largest_compressed_deltas_bytes":changes,"size_delta_bytes":other["size_bytes"].as_i64().unwrap()-v["size_bytes"].as_i64().unwrap()}),
            );
        }
        _ => return Err("artifact action: inspect, verify, release, list or diff".into()),
    }
    compact(a, &mut v);
    Ok(v)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selects_only_declared_variant_and_abi() {
        let root = env::temp_dir().join(format!(
            "atools-artifact-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let dir = root.join("apk/free/release");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("output-metadata.json");
        let mut m = json!({"variantName":"freeRelease","elements":[
            {"outputFile":"app-x86.apk","filters":[{"filterType":"ABI","value":"x86"}]},
            {"outputFile":"app-arm.apk","filters":[{"filterType":"ABI","value":"arm64-v8a"}]}
        ]});
        fs::write(&file, m.to_string()).unwrap();
        let mut a =
            json!({"output_dir":root,"variant":"freeRelease","format":"apk","abi":"arm64-v8a"});
        assert_eq!(
            list(&a, true).unwrap().into_keys().collect::<Vec<_>>(),
            [dir.join("app-arm.apk")]
        );
        a["variant"] = json!("debug");
        assert!(list(&a, true).unwrap().is_empty());
        a["variant"] = json!("freeRelease");
        m["elements"][1]["outputFile"] = json!("../other.apk");
        fs::write(&file, m.to_string()).unwrap();
        assert!(list(&a, true).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn verifies_manifest() {
        let mut v = json!({"signed":true,"abis":["arm64-v8a"]});
        manifest(
            &mut v,
            "package: name='a.b' versionCode='17' versionName='1.7'\nminSdkVersion:'29'\napplication-debuggable\nuses-permission: name='android.permission.INTERNET'",
            false,
        );
        assert_eq!(v["permissions"][0], "android.permission.INTERNET");
        assert_eq!(v["min_sdk"], "29");
        let a = json!({"abi":"arm64-v8a","version_code":17,"package":"a.b"});
        verify(&a, &mut v, false);
        assert_eq!(v["ok"], true);
        verify(&a, &mut v, true);
        assert_eq!(v["ok"], false);
        verify(
            &json!({"abi":"x86_64","certificate_sha256":"wrong"}),
            &mut v,
            false,
        );
        assert_eq!(v["issues"].as_array().unwrap().len(), 2);
    }
    #[test]
    fn verifies_bundle_manifest() {
        let mut v = json!({"signed":true,"abis":[],"format":"aab"});
        manifest(
            &mut v,
            r#"<manifest package="a.b" android:versionCode="3"><uses-permission android:name="example"/></manifest>"#,
            true,
        );
        assert_eq!(v["package"], "a.b");
        assert_eq!(v["permissions"][0], "example");
        verify(&json!({}), &mut v, true);
        assert_eq!(v["ok"], false);
    }
}
