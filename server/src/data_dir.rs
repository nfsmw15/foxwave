//! Where the server's data goes when nobody says so.

use std::path::{Path, PathBuf};

const NAME: &str = "data";

/// Whether a server has already stored its data in this directory.
pub fn in_use(dir: &Path) -> bool {
    // `server.json` and `instance.json` are from versions before the database.
    [crate::db::DB_FILE, crate::db::OLD_DB_FILE, "cert.der", "instance.json", "server.json"]
        .iter()
        .any(|f| dir.join(f).exists())
}

/// The data directory when none is configured.
///
/// On Windows the server is a program in some folder, started by double click
/// or from any terminal. `data` in the current directory then depends on how
/// it was started, and starting it elsewhere looks like all data is gone. So
/// it belongs next to the program. Elsewhere the current directory counts.
pub fn default_dir() -> PathBuf {
    let here = PathBuf::from(NAME);
    if !cfg!(windows) {
        return here;
    }
    match std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        Some(program_dir) => choose(program_dir.join(NAME), here),
        None => here,
    }
}

/// Next to the program, unless only the current directory has data (from
/// versions that always used that).
fn choose(beside_program: PathBuf, here: PathBuf) -> PathBuf {
    if !in_use(&beside_program) && in_use(&here) {
        here
    } else {
        beside_program
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_stays_with_the_program() {
        let base = std::env::temp_dir().join(format!("foxwave-datadir-{}", std::process::id()));
        let (program, here) = (base.join("program/data"), base.join("here/data"));
        std::fs::create_dir_all(&program).unwrap();
        std::fs::create_dir_all(&here).unwrap();
        let pick = || choose(program.clone(), here.clone());

        // Nothing anywhere: next to the program.
        assert_eq!(pick(), program);
        // Only the old place has data: keep using it.
        std::fs::write(here.join("voicechat.db"), "").unwrap();
        assert_eq!(pick(), here);
        // Both: the program's own.
        std::fs::write(program.join("foxwave.db"), "").unwrap();
        assert_eq!(pick(), program);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
