//! Append one complete record at a time. Rotation never discards earlier segments.
use serde_json::Value;
use std::{
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
static LOG_LOCK: Mutex<()> = Mutex::new(());

fn segment(name: &str, stem: &str) -> bool {
    name.strip_prefix(stem)
        .and_then(|n| n.strip_prefix('.'))
        .and_then(|n| n.strip_suffix(".jsonl"))
        .is_some_and(|n| n.len() == 20 && n.bytes().all(|b| b.is_ascii_digit()))
}
fn valid(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\\', ':', '\0']) && !matches!(id, "." | "..")
}
pub(crate) fn append(id: &str, data: &Value) -> io::Result<()> {
    let max = std::env::var("FREE_API_LOG_SEGMENT_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(32 * 1024 * 1024);
    append_at(Path::new("agent_logs"), id, data, max)
}
fn append_at(dir: &Path, id: &str, data: &Value, max: u64) -> io::Result<()> {
    if !valid(id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "日志标识无效"));
    }
    let mut line = serde_json::to_vec(data)?;
    line.push(b'\n');
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{id}.jsonl"));
    if path.is_symlink() {
        return Err(io::Error::other("日志文件是符号链接"));
    }
    if max > 0
        && path
            .metadata()
            .is_ok_and(|m| m.len() > 0 && m.len() + line.len() as u64 > max)
    {
        let mut n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros();
        loop {
            let target = dir.join(format!("{id}.{n:020}.jsonl"));
            if !target.try_exists()? {
                fs::rename(&path, target)?;
                break;
            }
            n += 1;
        }
    }
    let mut opts = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.create(true).append(true).read(true).open(path)?;
    // Isolate a partial final line left by a crash.
    if file.metadata()?.len() > 0 {
        use std::io::{Read, Seek, SeekFrom};
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            file.write_all(b"\n")?;
        }
    }
    file.write_all(&line)
}
pub(crate) fn read(path: &Path) -> Result<Vec<Value>, String> {
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let legacy = path.with_extension("json");
    let mut entries: Vec<Value> = if legacy.exists() {
        serde_json::from_reader(fs::File::open(legacy).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?
    } else {
        vec![]
    };
    let dir = path.parent().ok_or("日志目录不存在")?;
    if !dir.exists() {
        return Ok(entries);
    }
    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("无效日志名称")?;
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter(|e| segment(&e.file_name().to_string_lossy(), id))
        .map(|e| e.path())
        .collect();
    paths.sort();
    if path.exists() {
        paths.push(path.to_owned());
    }
    for file in paths {
        let lines =
            io::BufReader::new(fs::File::open(&file).map_err(|e| e.to_string())?).split(b'\n');
        for (i, line) in lines.enumerate() {
            let line = line.map_err(|e| e.to_string())?;
            if line.is_empty() {
                continue;
            }
            match serde_json::from_slice(&line) {
                Ok(v) => entries.push(v),
                Err(e) => eprintln!("跳过不完整的日志行 {}:{} {e}", file.display(), i + 1),
            }
        }
    }
    Ok(entries)
}

pub(crate) fn cleanup(dir: &Path, id: &str) {
    if !valid(id) || dir.is_symlink() {
        return;
    }
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(files) = fs::read_dir(dir) else { return };
    for file in files.flatten() {
        let name = file.file_name();
        let name = name.to_string_lossy();
        let Some(stem) = name
            .strip_suffix(".jsonl")
            .or_else(|| name.strip_suffix(".json"))
        else {
            continue;
        };
        let stem = stem
            .rsplit_once('.')
            .filter(|(base, _)| segment(&name, base))
            .map(|(base, _)| base)
            .unwrap_or(stem);
        let auxiliary = stem
            .strip_prefix(id)
            .and_then(|v| v.strip_prefix("__"))
            .is_some_and(|suffix| {
                matches!(suffix, "triage" | "retriage" | "finish-review")
                    || suffix
                        .strip_prefix("child-")
                        .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok())
                    || suffix
                        .strip_prefix("image-observation-")
                        .is_some_and(|s| s.len() == 12 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            });
        if stem == id || auxiliary {
            let _ = fs::remove_file(file.path());
        }
    }
}

#[test]
fn segments_keep_old_logs_and_isolate_sessions() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    fs::write(dir.join("a.json"), "[0]").unwrap();
    for i in 1..4 {
        append_at(dir, "a", &Value::from(i), 1).unwrap();
    }
    append_at(dir, "aa", &Value::from(4), 1).unwrap();
    assert_eq!(read(&dir.join("a.jsonl")).unwrap(), vec![0, 1, 2, 3]);
    append_at(dir, "a__triage", &Value::from(5), 1).unwrap();
    append_at(dir, "a__other", &Value::from(6), 1).unwrap();
    cleanup(dir, "a");
    assert!(!dir.join("a__triage.jsonl").exists());
    assert!(dir.join("a__other.jsonl").exists());
    assert!(read(&dir.join("a.jsonl")).unwrap().is_empty());
    assert_eq!(read(&dir.join("aa.jsonl")).unwrap(), vec![4]);
}
