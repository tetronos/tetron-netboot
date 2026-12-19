//! For installs without anybody in front of the machine: the machine reports
//! what it does, and asks before it does something that can not be undone.
//!
//! The permission is a file on this computer. Whoever watches the install makes
//! it, and the first question that finds it uses it up. So a machine that starts
//! a second time by accident gets no second permission.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Gate {
    file: PathBuf,
    /// A machine asks every few seconds. Only the first question is told.
    asked: AtomicBool,
}

/// What a question got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Go,
    /// Not yet. `first`: nobody asked before.
    Wait { first: bool },
}

impl Gate {
    /// A permission that is there already is from an earlier install, so it is
    /// refused and not used.
    pub fn new(file: &Path) -> Result<Gate, String> {
        if file.symlink_metadata().is_ok() {
            return Err(format!("{}: is there already. It would permit the install at once, so remove it first", file.display()));
        }
        Ok(Gate { file: file.into(), asked: AtomicBool::new(false) })
    }

    /// Removing the file is the test as well: of two questions at the same time
    /// only one can remove it.
    pub fn ask(&self) -> Answer {
        match std::fs::remove_file(&self.file) {
            Ok(()) => Answer::Go,
            Err(_) => Answer::Wait { first: !self.asked.swap(true, Ordering::SeqCst) },
        }
    }
}

/// Is this a name of a step, and not just any text from the network?
pub fn is_stage(s: &str) -> bool {
    (1..=40).contains(&s.len()) && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_permission_for_one_question() {
        let f = std::env::temp_dir().join(format!("tetron-netboot-gate-{}", std::process::id()));
        let g = Gate::new(&f).unwrap();
        assert_eq!((g.ask(), g.ask()), (Answer::Wait { first: true }, Answer::Wait { first: false }));
        std::fs::write(&f, "").unwrap();
        assert!(Gate::new(&f).is_err());
        let g = std::sync::Arc::new(g);
        let all: Vec<_> = (0..8).map(|_| std::thread::spawn({ let g = g.clone(); move || g.ask() })).collect();
        let go = all.into_iter().map(|t| t.join().unwrap()).filter(|a| *a == Answer::Go).count();
        assert!(go == 1 && !f.exists());
    }

    #[test]
    fn names_of_steps() {
        assert!(is_stage("config-read") && is_stage("installed"));
        for s in ["", "A", "a b", "a/b", "a\n", "../x"] {
            assert!(!is_stage(s), "{s:?}");
        }
    }
}
