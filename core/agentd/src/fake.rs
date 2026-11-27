//! A pretend system for tests: canned answers instead of real programs, and a
//! small home folder with a few things to clean up.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use pikko_agent::undo::{CommandRunner, UndoError};

pub struct FakeSystem;

impl CommandRunner for FakeSystem {
    fn run(&self, argv: &[&str]) -> Result<String, UndoError> {
        Ok(match argv {
            ["brightnessctl", "-m"] => "fake,backlight,500,50%,1000".to_string(),
            ["wpctl", "get-volume", ..] => "Volume: 0.50".to_string(),
            _ => String::new(),
        })
    }
}

pub fn seed_home(home: &Path) -> std::io::Result<()> {
    let installer = home.join("Downloads/setup.deb");
    fs::create_dir_all(installer.parent().unwrap())?;
    fs::write(&installer, vec![1u8; 4096])?;
    fs::OpenOptions::new()
        .write(true)
        .open(&installer)?
        .set_modified(SystemTime::now() - Duration::from_secs(45 * 86_400))?;
    fs::create_dir_all(home.join(".cache/thumbnails"))?;
    fs::write(home.join(".cache/thumbnails/a.png"), vec![2u8; 8192])?;
    fs::create_dir_all(home.join(".local/share/Trash/files"))?;
    fs::write(home.join(".local/share/Trash/files/old.iso"), vec![3u8; 2048])?;
    Ok(())
}
