//! The code that a user copies from the app into the extension once.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

const CODE_BYTES: usize = 16;

/// Returns the saved pairing code, or creates one on the first launch.
pub fn load_or_create(dir: &Path) -> io::Result<String> {
    let path = dir.join("pairing-code");
    match fs::read_to_string(&path) {
        Ok(code) if is_valid(&code) => return Ok(code),
        Ok(_) => fs::remove_file(&path)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }

    let mut bytes = [0u8; CODE_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let code: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();

    fs::create_dir_all(dir)?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&path)?.write_all(code.as_bytes())?;
    Ok(code)
}

fn is_valid(code: &str) -> bool {
    code.len() == CODE_BYTES * 2 && code.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_code_between_launches_and_replaces_a_damaged_one() {
        let dir = std::env::temp_dir().join(format!("pairing-test-{}", std::process::id()));
        let first = load_or_create(&dir).unwrap();
        assert!(is_valid(&first));
        assert_eq!(load_or_create(&dir).unwrap(), first);

        fs::write(dir.join("pairing-code"), "damaged").unwrap();
        let replaced = load_or_create(&dir).unwrap();
        assert!(is_valid(&replaced));
        assert_ne!(replaced, first);
        fs::remove_dir_all(dir).unwrap();
    }
}
