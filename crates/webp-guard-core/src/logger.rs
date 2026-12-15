use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct BoundedLogger {
    path: PathBuf,
    max_bytes: u64,
    lock: Mutex<()>,
}

impl BoundedLogger {
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        Self {
            path,
            max_bytes,
            lock: Mutex::new(()),
        }
    }

    pub fn log(&self, level: &str, msg: &str) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let line = format!(
            "[{}.{:03}] [{}] {}\n",
            elapsed.as_secs(),
            elapsed.subsec_millis(),
            level,
            msg
        );

        if let Ok(meta) = std::fs::metadata(&self.path) {
            if meta.len() > 0 && meta.len().saturating_add(line.len() as u64) > self.max_bytes {
                let mut old_os = self.path.as_os_str().to_os_string();
                old_os.push(".old");
                let old_path = PathBuf::from(old_os);
                let _ = std::fs::remove_file(&old_path);
                let _ = std::fs::rename(&self.path, &old_path);
            }
        }

        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_logger_caps_file_size() {
        let dir = TempDir::new().expect("temp dir");
        let log_path = dir.path().join("webp-guard.log");
        let logger = BoundedLogger::new(log_path.clone(), 512);

        for i in 0..40 {
            logger.log("INFO", &format!("converted item number {i:03} successfully"));
        }

        let meta = std::fs::metadata(&log_path).expect("log file exists");
        assert!(
            meta.len() <= 1024,
            "expected bounded log <= 1024 bytes, got {}",
            meta.len()
        );

        let contents = std::fs::read_to_string(&log_path).expect("read log");
        assert!(
            contents.contains("converted item number 039 successfully"),
            "expected latest line in log, got: {contents}"
        );

        let old_path = dir.path().join("webp-guard.log.old");
        let old_meta = std::fs::metadata(&old_path).expect("rotated .old log exists");
        assert!(
            old_meta.len() <= 512,
            "expected rotated .old log <= 512 bytes, got {}",
            old_meta.len()
        );
    }
}
