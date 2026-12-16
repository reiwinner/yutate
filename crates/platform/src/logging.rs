//! Потокобезопасное логирование в файл с ротацией (`%LOCALAPPDATA%\Yutate\logs\`)
//! и обязательной фильтрацией секретов (AGENTS.md, правило 6).

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::paths;

/// Максимальный размер одного файла лога до ротации (2 МиБ).
pub const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Количество архивных копий (`yutate.log.1` .. `yutate.log.4`).
pub const MAX_LOG_ROTATIONS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    fn tag(self) -> &'static str {
        match self {
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

struct LoggerInner {
    rotating_path: PathBuf,
    mirror_path: Option<PathBuf>,
    max_bytes: u64,
    max_rotations: usize,
}

impl LoggerInner {
    fn new(rotating_path: PathBuf, mirror_path: Option<PathBuf>) -> Self {
        if let Some(parent) = rotating_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Some(mp) = &mirror_path {
            if let Some(parent) = mp.parent() {
                let _ = fs::create_dir_all(parent);
            }
            // В тестовых прогонах (`--log-file`) начинаем с чистого зеркального файла.
            let _ = fs::write(mp, "");
        }
        Self {
            rotating_path,
            mirror_path,
            max_bytes: MAX_LOG_FILE_BYTES,
            max_rotations: MAX_LOG_ROTATIONS,
        }
    }

    fn rotate_if_needed(&self) {
        let Ok(meta) = fs::metadata(&self.rotating_path) else {
            return;
        };
        if meta.len() < self.max_bytes {
            return;
        }
        rotate_log_files(&self.rotating_path, self.max_rotations);
    }

    fn write_sanitized(&self, formatted_line: &str, raw_mirror_line: Option<&str>) {
        self.rotate_if_needed();
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.rotating_path)
        {
            let _ = writeln!(file, "{formatted_line}");
        }
        if let Some(mp) = &self.mirror_path {
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(mp) {
                let text = raw_mirror_line.unwrap_or(formatted_line);
                let _ = writeln!(file, "{text}");
            }
        }
    }
}

static GLOBAL_LOGGER: OnceLock<Mutex<LoggerInner>> = OnceLock::new();

/// Инициализирует глобальный логгер с ротацией в `%LOCALAPPDATA%\Yutate\logs\yutate.log`.
/// Если передан `explicit_mirror` (флаг `--log-file`), все записи дополнительно дублируются туда.
pub fn init(explicit_mirror: Option<PathBuf>) -> PathBuf {
    let primary = paths::logs_dir().join("yutate.log");
    let cell = GLOBAL_LOGGER.get_or_init(|| {
        Mutex::new(LoggerInner::new(primary.clone(), explicit_mirror.clone()))
    });
    if let Ok(mut guard) = cell.lock() {
        if explicit_mirror.is_some() && guard.mirror_path != explicit_mirror {
            if let Some(mp) = &explicit_mirror {
                if let Some(parent) = mp.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(mp, "");
            }
            guard.mirror_path = explicit_mirror;
        }
        return guard.rotating_path.clone();
    }
    primary
}

/// Возвращает путь к текущему основному файлу лога.
pub fn current_log_path() -> PathBuf {
    if let Some(cell) = GLOBAL_LOGGER.get() {
        if let Ok(guard) = cell.lock() {
            return guard.rotating_path.clone();
        }
    }
    paths::logs_dir().join("yutate.log")
}

/// Возвращает путь к дополнительному `--log-file`, если он задан.
pub fn mirror_log_path() -> Option<PathBuf> {
    GLOBAL_LOGGER
        .get()
        .and_then(|c| c.lock().ok())
        .and_then(|g| g.mirror_path.clone())
}

/// Записывает структурированную строку с меткой времени и уровнем (секреты автоматически вырезаются).
pub fn log(level: LogLevel, msg: &str) {
    let sanitized = sanitize_secrets(msg);
    let (_, ts) = paths::local_timestamp_parts();
    let formatted = format!("[{ts}] [{}] {sanitized}", level.tag());
    if let Some(cell) = GLOBAL_LOGGER.get() {
        if let Ok(guard) = cell.lock() {
            guard.write_sanitized(&formatted, Some(&sanitized));
            return;
        }
    }
    // Если логгер ещё не инициализирован — записываем напрямую в дефолтный каталог.
    let path = paths::logs_dir().join("yutate.log");
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{formatted}");
    }
}

pub fn debug(msg: &str) {
    log(LogLevel::Debug, msg);
}

pub fn info(msg: &str) {
    log(LogLevel::Info, msg);
}

pub fn warn(msg: &str) {
    log(LogLevel::Warn, msg);
}

pub fn error(msg: &str) {
    log(LogLevel::Error, msg);
}

/// Выполняет ротацию: `name.log.(N-1)` -> `name.log.N`, ..., `name.log` -> `name.log.1`.
pub fn rotate_log_files(base_path: &Path, max_rotations: usize) {
    if max_rotations == 0 {
        let _ = File::create(base_path);
        return;
    }
    let rotated = |idx: usize| -> PathBuf {
        let mut os = base_path.as_os_str().to_os_string();
        os.push(format!(".{idx}"));
        PathBuf::from(os)
    };
    let oldest = rotated(max_rotations);
    let _ = fs::remove_file(&oldest);
    for idx in (1..max_rotations).rev() {
        let from = rotated(idx);
        let to = rotated(idx + 1);
        if from.exists() {
            let _ = fs::rename(&from, &to);
        }
    }
    if base_path.exists() {
        let _ = fs::rename(base_path, rotated(1));
    }
}

/// Возвращает список существующих файлов логов (`yutate.log` + ротированные копии), от новых к старым.
pub fn collect_log_files() -> Vec<PathBuf> {
    let base = current_log_path();
    let mut files = Vec::new();
    if base.exists() {
        files.push(base.clone());
    }
    for idx in 1..=MAX_LOG_ROTATIONS {
        let mut os = base.as_os_str().to_os_string();
        os.push(format!(".{idx}"));
        let p = PathBuf::from(os);
        if p.exists() {
            files.push(p);
        }
    }
    files
}

/// Ключевые имена заголовков и параметров, значения которых заменяются на `[redacted]`
/// (AGENTS.md, правило 6: cookies, токены и client secret никогда не попадают в логи и отчёты).
const SECRET_KEYS: &[&str] = &[
    "authorization",
    "cookie",
    "set-cookie",
    "client_secret",
    "refresh_token",
    "access_token",
    "id_token",
    "sapisid",
    "apisid",
    "hsid",
    "ssid",
    "psid",
    "__secure-3psid",
    "__secure-1psid",
    "__secure-3papisid",
    "__secure-1papisid",
    "login_info",
    "password",
    "token",
];

/// Вырезает секреты (cookies, OAuth-токены, client_secret, Authorization, пароли) из текста лога.
pub fn sanitize_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (idx, line) in input.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let clean_line = sanitize_line(line);
        out.push_str(&clean_line);
    }
    out
}

fn sanitize_line(line: &str) -> String {
    let lower = line.to_ascii_lowercase();

    // 1. Заголовки вида `Authorization: Bearer ...` или `Cookie: SID=...` — скрываем до конца строки.
    for header in ["authorization:", "cookie:", "set-cookie:"] {
        if let Some(pos) = lower.find(header) {
            let prefix_end = pos + header.len();
            return format!("{} [redacted]", &line[..prefix_end]);
        }
    }

    // 2. Пары key=value и JSON `"key": "value"` — заменяем только значение.
    let mut result = line.to_string();
    for key in SECRET_KEYS {
        result = redact_key_occurrences(&result, key);
    }
    result
}

fn redact_key_occurrences(text: &str, key_lower: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let mut cursor = 0usize;

    while cursor < text.len() {
        let Some(rel_pos) = lower[cursor..].find(key_lower) else {
            out.push_str(&text[cursor..]);
            break;
        };
        let pos = cursor + rel_pos;
        let before_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let after_key = pos + key_lower.len();
        if !before_ok || after_key >= text.len() {
            out.push_str(&text[cursor..after_key]);
            cursor = after_key;
            continue;
        }

        // Проверяем разделитель `=` или `:` (допуская кавычку и пробелы для JSON).
        let mut sep = after_key;
        if sep < text.len() && bytes[sep] == b'"' {
            sep += 1;
        }
        while sep < text.len() && bytes[sep] == b' ' {
            sep += 1;
        }
        if sep >= text.len() || (bytes[sep] != b'=' && bytes[sep] != b':') {
            out.push_str(&text[cursor..after_key]);
            cursor = after_key;
            continue;
        }
        let is_colon = bytes[sep] == b':';
        sep += 1;
        while sep < text.len() && bytes[sep] == b' ' {
            sep += 1;
        }

        out.push_str(&text[cursor..sep]);

        if sep < text.len() && bytes[sep] == b'"' {
            // Значение в кавычках (JSON / key="secret").
            out.push('"');
            let val_start = sep + 1;
            let mut val_end = val_start;
            while val_end < text.len() {
                if bytes[val_end] == b'\\' && val_end + 1 < text.len() {
                    val_end += 2;
                    continue;
                }
                if bytes[val_end] == b'"' {
                    break;
                }
                val_end += 1;
            }
            out.push_str("[redacted]");
            if val_end < text.len() && bytes[val_end] == b'"' {
                out.push('"');
                cursor = val_end + 1;
            } else {
                cursor = val_end;
            }
        } else {
            // Значение без кавычек до разделителя (`&`, `;`, `,`, `}`, пробел, `\r`).
            let mut val_end = sep;
            while val_end < text.len() {
                let b = bytes[val_end];
                if matches!(b, b'&' | b';' | b',' | b'}' | b']' | b' ' | b'\t' | b'\r')
                    || (is_colon && b == b'\n')
                {
                    break;
                }
                val_end += 1;
            }
            out.push_str("[redacted]");
            cursor = val_end;
        }
    }

    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_cookies_tokens_and_client_secret() {
        let sample = concat!(
            "Cookie: SID=abc123; SAPISID=xyz987\n",
            "Authorization: Bearer ya29.super-secret-token\n",
            "url=https://example.com/oauth?client_secret=mysec123&refresh_token=rt_999&ok=1\n",
            "{\"access_token\": \"tok_abc\", \"title\": \"normal\"}\n",
            "normal line without secrets"
        );
        let clean = sanitize_secrets(sample);
        assert!(!clean.contains("abc123"));
        assert!(!clean.contains("xyz987"));
        assert!(!clean.contains("ya29.super-secret-token"));
        assert!(!clean.contains("mysec123"));
        assert!(!clean.contains("rt_999"));
        assert!(!clean.contains("tok_abc"));
        assert!(clean.contains("[redacted]"));
        assert!(clean.contains("ok=1"));
        assert!(clean.contains("\"title\": \"normal\""));
        assert!(clean.contains("normal line without secrets"));
    }

    #[test]
    fn rotates_log_files_up_to_limit() {
        let dir = std::env::temp_dir().join(format!("yutate-rot-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let base = dir.join("yutate.log");

        fs::write(&base, "gen1").unwrap();
        rotate_log_files(&base, 2);
        assert!(!base.exists());
        assert_eq!(
            fs::read_to_string(dir.join("yutate.log.1")).unwrap(),
            "gen1"
        );

        fs::write(&base, "gen2").unwrap();
        rotate_log_files(&base, 2);
        assert_eq!(
            fs::read_to_string(dir.join("yutate.log.1")).unwrap(),
            "gen2"
        );
        assert_eq!(
            fs::read_to_string(dir.join("yutate.log.2")).unwrap(),
            "gen1"
        );

        fs::write(&base, "gen3").unwrap();
        rotate_log_files(&base, 2);
        assert_eq!(
            fs::read_to_string(dir.join("yutate.log.1")).unwrap(),
            "gen3"
        );
        assert_eq!(
            fs::read_to_string(dir.join("yutate.log.2")).unwrap(),
            "gen2"
        );
        assert!(!dir.join("yutate.log.3").exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
