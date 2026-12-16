//! Общие помощники разбора JSON InnerTube.

use serde_json::Value;

/// Текст из `simpleText` / `runs[].text` / `content` / строки.
pub fn text(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(s) = v.get("content").and_then(Value::as_str) {
        return s.to_string();
    }
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let mut s = String::new();
        for run in runs {
            if let Some(t) = run.get("text").and_then(Value::as_str) {
                s.push_str(t);
            }
        }
        return s;
    }
    String::new()
}

/// Текст по JSON-указателю; пустая строка, если поля нет.
pub fn text_at(v: &Value, pointer: &str) -> String {
    v.pointer(pointer).map(text).unwrap_or_default()
}

/// Непустой текст по первому подходящему указателю.
pub fn first_text(v: &Value, pointers: &[&str]) -> Option<String> {
    pointers
        .iter()
        .map(|p| text_at(v, p))
        .find(|s| !s.trim().is_empty())
}

/// Рекурсивно собирает все значения с ключом `key` (в порядке обхода).
pub fn collect_key<'a>(v: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                if k == key {
                    out.push(val);
                }
                collect_key(val, key, out);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_key(item, key, out);
            }
        }
        _ => {}
    }
}

/// Первое значение с ключом `key` в глубину.
pub fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                return Some(found);
            }
            map.values().find_map(|val| find_key(val, key))
        }
        Value::Array(arr) => arr.iter().find_map(|item| find_key(item, key)),
        _ => None,
    }
}

/// `//host/...` → `https://host/...`.
pub fn normalize_url(url: &str) -> String {
    if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_string()
    }
}

/// URL самого крупного изображения из массива `[{url,width,height}]`.
pub fn best_image_url(arr: Option<&Value>) -> Option<String> {
    let arr = arr?.as_array()?;
    arr.iter()
        .filter_map(|item| {
            let url = item.get("url")?.as_str()?;
            let w = item.get("width").and_then(Value::as_u64).unwrap_or(0);
            Some((w, url))
        })
        .max_by_key(|(w, _)| *w)
        .map(|(_, u)| normalize_url(u))
}

/// Первый `browseId` канала (`UC…`) внутри поддерева.
pub fn find_channel_id(v: &Value) -> Option<String> {
    let mut eps = Vec::new();
    collect_key(v, "browseEndpoint", &mut eps);
    eps.into_iter()
        .filter_map(|e| e.get("browseId").and_then(Value::as_str))
        .find(|id| id.starts_with("UC"))
        .map(str::to_owned)
}

/// Первый токен продолжения ленты (внутри `continuationItemRenderer` / `continuationItemViewModel`
/// или устаревшего `nextContinuationData` — так пропускаются чипы фильтров/сортировки с их `continuationCommand`).
pub fn find_continuation(v: &Value) -> Option<String> {
    let mut items = Vec::new();
    collect_key(v, "continuationItemRenderer", &mut items);
    collect_key(v, "continuationItemViewModel", &mut items);
    for item in items {
        let mut cmds = Vec::new();
        collect_key(item, "continuationCommand", &mut cmds);
        if let Some(tok) = cmds
            .into_iter()
            .find_map(|c| c.get("token").and_then(Value::as_str))
        {
            return Some(tok.to_owned());
        }
    }
    // Старый формат: nextContinuationData.continuation
    let mut legacy = Vec::new();
    collect_key(v, "nextContinuationData", &mut legacy);
    legacy
        .into_iter()
        .find_map(|c| c.get("continuation").and_then(Value::as_str))
        .map(str::to_owned)
}

/// Похоже ли на длительность вида `3:33` / `1:02:03`.
pub fn looks_like_duration(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && s.contains(':')
        && s.split(':')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_variants() {
        assert_eq!(text(&json!("a")), "a");
        assert_eq!(text(&json!({"simpleText": "b"})), "b");
        assert_eq!(text(&json!({"runs": [{"text": "c"}, {"text": "d"}]})), "cd");
        assert_eq!(text(&json!({"content": "e"})), "e");
    }

    #[test]
    fn durations() {
        assert!(looks_like_duration("3:33"));
        assert!(looks_like_duration("1:02:03"));
        assert!(!looks_like_duration("LIVE"));
        assert!(!looks_like_duration("12 videos"));
    }

    #[test]
    fn best_image_picks_widest() {
        let v = json!([{"url": "//a/1", "width": 10}, {"url": "//a/2", "width": 40}]);
        assert_eq!(best_image_url(Some(&v)).as_deref(), Some("https://a/2"));
    }
}
