//! Finding PHPStan and PHP_CodeSniffer: the project's own first, then the ones
//! installed for the user.

use std::path::{Path, PathBuf};

use fs::Fs;

use crate::config::Linters;

pub async fn find_linters(root: &Path, fs: &dyn Fs) -> Linters {
    let mut folders = vec![root.join("vendor").join("bin")];
    folders.extend([
        paths::home_dir().join(".composer/vendor/bin"),
        paths::home_dir().join(".config/composer/vendor/bin"),
    ]);
    if let Some(path) = std::env::var_os("PATH") {
        folders.extend(std::env::split_paths(&path));
    }
    Linters {
        phpstan: find("phpstan", &folders, fs).await,
        code_sniffer: find("phpcs", &folders, fs).await,
    }
}

async fn find(name: &str, folders: &[PathBuf], fs: &dyn Fs) -> Option<PathBuf> {
    for folder in folders {
        let path = folder.join(name);
        if fs.is_file(&path).await {
            return Some(path);
        }
    }
    None
}
