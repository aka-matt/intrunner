use anyhow::{Context, Result, bail, ensure};
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt};
use cap_std::fs::{Dir, Metadata, OpenOptions};
use std::{
    io::{ErrorKind, Read, Write},
    path::Path,
};

pub const FILE: u64 = 1 << 20;

pub fn allowed(name: &str) -> bool {
    let s = name.to_lowercase();
    let stem = s.split('.').next().unwrap_or("");
    !s.is_empty()
        && !s.starts_with('.')
        && !s.contains(".env.")
        && !s.ends_with([' ', '.'])
        && !s.contains(['/', '\\', ':', '~', '<', '>', '|', '?', '*', '"'])
        && !s.chars().any(char::is_control)
        && !matches!(
            stem,
            "con"
                | "prn"
                | "aux"
                | "nul"
                | "conin$"
                | "conout$"
                | "credentials"
                | "secrets"
                | "id_rsa"
                | "id_ed25519"
                | "id_ecdsa"
                | "appdata"
                | "library"
                | "passwd"
                | "shadow"
        )
        && !stem
            .starts_with("com")
            .then(|| &stem[3..])
            .is_some_and(|v| v.chars().count() == 1)
        && !stem
            .starts_with("lpt")
            .then(|| &stem[3..])
            .is_some_and(|v| v.chars().count() == 1)
        && ![".pem", ".key", ".p12", ".pfx", ".env", ".kdbx"]
            .iter()
            .any(|ext| s.ends_with(ext))
}
fn regular(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_std::fs::MetadataExt as WindowsMetadata;
        if m.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    m.is_dir() || m.is_file()
}
fn identity(m: &Metadata) -> (u64, u64) {
    (m.dev(), m.ino())
}
fn directory(d: &Dir, name: &str) -> Result<Dir> {
    ensure!(allowed(name), "禁止访问该路径");
    let m = d.symlink_metadata(name)?;
    ensure!(regular(&m) && m.is_dir(), "目录或链接无效");
    let next = d.open_dir_nofollow(name)?;
    ensure!(
        next.dir_metadata()?.dev() == d.dir_metadata()?.dev(),
        "跨设备访问"
    );
    Ok(next)
}
pub struct Workspace(Dir, Vec<(u64, u64)>, usize);
pub type Snapshot = (String, u64, u64);
impl Workspace {
    pub fn open(root: &Path, private: &[&Path]) -> Result<Self> {
        let abs = std::path::absolute(root)?;
        let p = root.canonicalize()?;
        ensure!(
            p.parent().is_some()
                && !private.iter().any(|path| p.starts_with(path))
                && p != std::env::home_dir().context("home")?.canonicalize()?,
            "禁止使用该工作目录"
        );
        for path in abs.ancestors().filter(|x| x.parent().is_some()) {
            let m = std::fs::symlink_metadata(path)?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(m.file_attributes() & 0x400 == 0, "禁止重解析点");
            }
            ensure!(!m.is_symlink(), "工作目录不能经过链接");
        }
        let lower = p.to_string_lossy().replace('\\', "/").to_lowercase();
        let parts: Vec<_> = lower.split('/').filter(|v| !v.is_empty()).collect();
        for part in &parts {
            ensure!(
                !matches!(
                    *part,
                    ".ssh"
                        | "credentials"
                        | "secrets"
                        | ".azure"
                        | ".docker"
                        | ".password-store"
                        | ".local"
                        | ".mozilla"
                        | ".aws"
                        | ".gnupg"
                        | ".config"
                        | ".kube"
                        | ".intrunner"
                        | ".git"
                        | "appdata"
                        | "windows"
                        | "program files"
                        | "program files (x86)"
                        | "programdata"
                        | "library"
                ),
                "禁止系统或凭据目录"
            );
        }
        #[cfg(unix)]
        ensure!(
            !matches!(
                parts.first().copied(),
                Some(
                    "etc"
                        | "proc"
                        | "sys"
                        | "dev"
                        | "usr"
                        | "var"
                        | "boot"
                        | "bin"
                        | "sbin"
                        | "lib"
                        | "lib64"
                        | "system"
                        | "applications"
                        | "run"
                        | "opt"
                )
            ) && (!lower.starts_with("/private/") || lower.starts_with("/private/tmp/"))
                && !(parts.first() == Some(&"mnt") && parts.len() == 2)
                && !matches!(
                    lower.as_str(),
                    "/private" | "/home" | "/users" | "/root" | "/tmp" | "/mnt" | "/media"
                ),
            "禁止系统目录"
        );
        #[cfg(windows)]
        ensure!(
            !parts.ends_with(&["users"]) && !parts.contains(&"unc"),
            "禁止系统目录"
        );
        // Open each component of the canonical path without following a swapped link.
        let root = p.ancestors().last().context("无磁盘根目录")?;
        let mut dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
        for part in p.strip_prefix(root)?.iter() {
            let m = dir.symlink_metadata(part)?;
            ensure!(regular(&m) && m.is_dir(), "目录类型不安全");
            dir = dir.open_dir_nofollow(part)?;
        }
        let mut blocked = Vec::new();
        for path in private {
            let protected = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
            blocked.push(identity(&protected.dir_metadata()?));
        }
        Ok(Self(dir, blocked, FILE as usize))
    }
    fn dir(&self, path: &str) -> Result<Dir> {
        let mut d = self.0.try_clone()?;
        if path != "." {
            for s in path.split('/') {
                d = directory(&d, s)?;
                ensure!(
                    !self.1.contains(&identity(&d.dir_metadata()?)),
                    "禁止访问程序私有目录"
                );
            }
        }
        Ok(d)
    }
    pub fn list(&self, path: &str) -> Result<Vec<String>> {
        Ok(self
            .entries(path)?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }
    pub fn entries(&self, path: &str) -> Result<Vec<(String, bool)>> {
        let d = self.dir(path)?;
        let mut items = vec![];
        let mut total = 0;
        for (i, e) in d.entries()?.enumerate() {
            ensure!(i < 4096, "目录过大");
            let Ok(n) = e?.file_name().into_string() else {
                continue;
            };
            if !allowed(&n) {
                continue;
            }
            let m = d.symlink_metadata(&n)?;
            if !regular(&m) {
                continue;
            }
            if m.is_dir() {
                if self
                    .1
                    .contains(&identity(&directory(&d, &n)?.dir_metadata()?))
                {
                    continue;
                }
            } else {
                open_file(&d, &n)?;
            }
            total += n.len();
            ensure!(total < FILE as usize, "目录过大");
            items.push((n, m.is_dir()))
        }
        items.sort();
        Ok(items)
    }
    fn target<'a>(&self, path: &'a str) -> Result<(Dir, &'a str)> {
        let (dir, name) = path.rsplit_once('/').unwrap_or((".", path));
        ensure!(allowed(name), "文件路径无效或受保护");
        Ok((self.dir(dir)?, name))
    }
    pub fn with_file_limit(mut self, bytes: usize) -> Self {
        self.2 = bytes;
        self
    }
    pub fn snapshot(&self, path: &str) -> Result<Option<Snapshot>> {
        let (d, n) = self.target(path)?;
        snapshot(&d, n, self.2)
    }
    pub fn read(&self, path: &str) -> Result<String> {
        Ok(self.snapshot(path)?.context("文件不存在")?.0)
    }
    pub fn write(
        &self,
        path: &str,
        old: &Option<Snapshot>,
        text: &str,
        check: impl Fn() -> Result<()>,
    ) -> Result<()> {
        ensure!(text.len() <= self.2, "文件过大");
        let (d, n) = self.target(path)?;
        let tmp = format!(".intrunner-{}", crate::random()?);
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = d.open_with(&tmp, &opts)?;
        let result = (|| {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            let id = identity(&file.metadata()?);
            drop(file);
            ensure!(
                snapshot(&d, &tmp, self.2)?
                    .is_some_and(|(s, dev, ino)| s == text && (dev, ino) == id),
                "临时文件变更"
            );
            ensure!(
                &snapshot(&d, n, self.2)? == old
                    && identity(&self.target(path)?.0.dir_metadata()?)
                        == identity(&d.dir_metadata()?),
                "目标已变更"
            );
            check()?;
            if old.is_none() {
                d.hard_link(&tmp, &d, n)?;
            } else {
                d.rename(&tmp, &d, n)?;
            }
            Ok(())
        })();
        if result.is_err() || old.is_none() {
            let _ = d.remove_file(tmp);
        }
        result
    }
}
fn open_file(d: &Dir, n: &str) -> Result<cap_std::fs::File> {
    let mut opts = OpenOptions::new();
    opts.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let f = d.open_with(n, &opts)?;
    let m = f.metadata()?;
    ensure!(
        regular(&m) && m.is_file() && m.nlink() == 1 && m.dev() == d.dir_metadata()?.dev(),
        "禁止特殊文件或硬链接"
    );
    Ok(f)
}
fn snapshot(d: &Dir, n: &str, limit: usize) -> Result<Option<Snapshot>> {
    match d.symlink_metadata(n) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => bail!(e),
        Ok(m) => ensure!(regular(&m) && m.is_file(), "禁止链接或特殊文件"),
    }
    let file = open_file(d, n)?;
    let m = file.metadata()?;
    let mut s = String::new();
    file.take(limit as u64 + 1).read_to_string(&mut s)?;
    ensure!(s.len() <= limit, "文件过大");
    Ok(Some((s, m.dev(), m.ino())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn workspace() -> (tempfile::TempDir, Workspace) {
        let tmp = tempfile::tempdir_in(".").unwrap();
        let path = tmp.path().canonicalize().unwrap();
        let w = Workspace::open(&path, &[]).unwrap();
        (tmp, w)
    }
    #[test]
    fn protect_install_data() {
        let (tmp, _) = workspace();
        let root = tmp.path().canonicalize().unwrap();
        let dirs = [root.join("data"), root.join("scripts")];
        for path in &dirs {
            fs::create_dir(path).unwrap();
        }
        let private = [dirs[0].as_path(), dirs[1].as_path()];
        let w = Workspace::open(&root, &private).unwrap();
        assert!(w.list(".").unwrap().is_empty());
        for path in private {
            assert!(Workspace::open(path, &private).is_err());
        }
        assert!(w.snapshot("data/config.json").is_err());
        assert!(w.snapshot("scripts/demo.js").is_err());
    }
    #[test]
    fn reject_paths_and_links() {
        let (tmp, w) = workspace();
        for s in [
            "../file",
            "/etc/passwd",
            "C:/Windows/test",
            "x\\y",
            "x:y",
            "a/../b",
            ".env",
            ".aws/token",
            "k.key",
            "nul.txt",
            "dir/.intrunner/config.json",
            "com1",
            "a//b",
        ] {
            assert!(w.snapshot(s).is_err(), "{s}")
        }
        let a = tmp.path().join("a");
        fs::write(&a, "a").unwrap();
        fs::hard_link(&a, tmp.path().join("b")).unwrap();
        assert!(w.read("a").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink("a", tmp.path().join("s")).unwrap();
            symlink(".", tmp.path().join("loop")).unwrap();
            assert!(w.snapshot("s").is_err());
            assert!(w.snapshot("loop/missing").is_err());
            assert!(Workspace::open(Path::new("/"), &[tmp.path()]).is_err());
        }
    }
    #[test]
    fn recheck_and_cancel() {
        let (tmp, w) = workspace();
        w.write("a", &None, "original", || Ok(())).unwrap();
        assert!(w.write("a", &None, "changed", || Ok(())).is_err());
        let old = w.snapshot("a").unwrap();
        assert!(
            w.write("a", &old, "changed", || bail!("cancelled"))
                .is_err()
        );
        assert_eq!(w.read("a").unwrap(), "original");
        fs::write(tmp.path().join("a"), "other").unwrap();
        assert!(w.write("a", &old, "changed", || Ok(())).is_err());
        assert_eq!(w.read("a").unwrap(), "other");
        assert_eq!(w.list(".").unwrap(), vec!["a"]);
        fs::write(tmp.path().join("a"), vec![0; FILE as usize + 1]).unwrap();
        assert!(w.read("a").is_err());
    }
}
