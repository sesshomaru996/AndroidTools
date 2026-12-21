//! Summarize Gradle's local --profile report; no remote build scan.
use regex::Regex;
use serde_json::{Value, json};
use std::{fs, path::Path, time::UNIX_EPOCH};

fn slowest(html: &str) -> Value {
    let row =
        Regex::new(r#"(?s)<td class="indentPath">\s*(:[^<]+)</td>\s*<td[^>]*>\s*([^<]+)</td>"#)
            .unwrap();
    let time = Regex::new(r"([0-9]+(?:[.,][0-9]+)?)\s*(ms|s|m|h)").unwrap();
    let mut tasks = Vec::new();
    for m in row.captures_iter(html) {
        let name = m[1].trim();
        if !name.contains(':') || name.contains(' ') {
            continue;
        }
        let mut ms = 0.;
        for part in time.captures_iter(&m[2]) {
            let factor = match &part[2] {
                "ms" => 1.,
                "s" => 1000.,
                "m" => 60000.,
                _ => 3600000.,
            };
            ms += factor * part[1].replace(',', ".").parse::<f64>().unwrap_or_default();
        }
        if ms > 0. {
            tasks.push((ms.round() as u64, name.to_owned()))
        }
    }
    tasks.sort_unstable_by(|a, b| b.cmp(a));
    json!(
        tasks
            .into_iter()
            .take(5)
            .map(|(ms, task)| json!({"task":task,"ms":ms}))
            .collect::<Vec<_>>()
    )
}
pub fn report(plan: &Value) -> Value {
    let root = Path::new(plan["cwd"].as_str().unwrap()).join("build/reports/profile");
    let start = plan["started_ms"].as_u64().unwrap_or_default();
    let latest = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "html"
                || !entry.file_name().to_string_lossy().starts_with("profile-")
            {
                return None;
            }
            let t = entry
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_millis();
            (t >= start as u128).then_some((t, path))
        })
        .max();
    if let Some((_, path)) = latest
        && let Ok(html) = fs::read_to_string(&path)
    {
        return json!({"report":path,"slowest_tasks":slowest(&html)});
    }
    json!({"note":"No new Gradle profile report found"})
}
#[test]
fn sorts_durations() {
    let v = slowest(
        r#"<td>:app</td><td>45s</td><td class="indentPath">:app:a</td><td class="numeric">2.5s</td>
 <td class="indentPath">:app:b</td><td>1m 3.4s</td><td class="indentPath">:app:c</td><td>1ms</td>"#,
    );
    assert_eq!(v[0]["ms"], 63400);
    assert_eq!(v[1]["task"], ":app:a");
}
