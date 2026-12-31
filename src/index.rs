use super::{Result, source};
use std::{
    cell::UnsafeCell,
    collections::BTreeSet,
    ffi::OsString,
    fs, io,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::WAIT_TIMEOUT,
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
        FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, ReadDirectoryChangesW,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Threading::WaitForSingleObject,
    },
};

// One overlapped read per directory handle. The OS owns both buffers until completion.
struct Watch {
    dir: fs::File,
    state: Box<UnsafeCell<OVERLAPPED>>,
    data: Box<UnsafeCell<[u32; 16384]>>,
    pending: bool,
}
// SAFETY: The buffers have stable heap addresses, access is serialized by Backend's
// index mutex, and Drop waits for cancellation before freeing either allocation.
unsafe impl Send for Watch {}

impl Watch {
    fn start(path: &Path) -> io::Result<Self> {
        let dir = fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
            .open(path)?;
        let mut watch = Self {
            dir,
            state: Box::new(UnsafeCell::new(OVERLAPPED::default())),
            data: Box::new(UnsafeCell::new([0; 16384])),
            pending: false,
        };
        watch.arm()?;
        Ok(watch)
    }
    fn arm(&mut self) -> io::Result<()> {
        *self.state.get_mut() = OVERLAPPED::default();
        // SAFETY: data is DWORD aligned, and this handle has no outstanding request.
        self.pending = unsafe {
            ReadDirectoryChangesW(
                self.dir.as_raw_handle(),
                self.data.get().cast(),
                65536,
                1,
                FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_FILE_NAME,
                std::ptr::null_mut(),
                self.state.get(),
                None,
            )
        } != 0;
        if !self.pending {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    fn ready(&self) -> bool {
        // SAFETY: the file handle is live for the entire wait.
        unsafe { WaitForSingleObject(self.dir.as_raw_handle(), 0) != WAIT_TIMEOUT }
    }
    fn changes(&mut self) -> io::Result<Vec<PathBuf>> {
        let mut paths = Vec::new();
        for _ in 0..8 {
            if !self.ready() {
                break;
            }
            let mut bytes = 0;
            // SAFETY: the read submitted by arm references this exact OVERLAPPED.
            if unsafe {
                GetOverlappedResult(self.dir.as_raw_handle(), self.state.get(), &mut bytes, 0)
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            self.pending = false;
            if bytes == 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut data = &self.data.get_mut()[..(bytes as usize).div_ceil(4)];
            loop {
                if data.len() < 3 || data[2] % 2 != 0 || data[2] as usize > (data.len() - 3) * 4 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let name: Vec<u16> = data[3..]
                    .iter()
                    .flat_map(|n| [*n as u16, (*n >> 16) as u16])
                    .take(data[2] as usize / 2)
                    .collect();
                paths.push(PathBuf::from(OsString::from_wide(&name)));
                if data[0] == 0 {
                    break;
                }
                let next = data[0] as usize / 4;
                if next < 3 || next >= data.len() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                data = &data[next..];
            }
            self.arm()?;
        }
        Ok(paths)
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        if self.pending {
            let mut bytes = 0;
            // SAFETY: wait even if cancellation races with completion.
            unsafe {
                CancelIoEx(self.dir.as_raw_handle(), self.state.get());
                GetOverlappedResult(self.dir.as_raw_handle(), self.state.get(), &mut bytes, 1);
            }
        }
    }
}

fn ignored(name: &std::ffi::OsStr) -> bool {
    let n = name.to_string_lossy();
    n.starts_with('.')
        || matches!(
            n.as_ref(),
            "Library"
                | "Temp"
                | "Build"
                | "MemoryCaptures"
                | "Recordings"
                | "Logs"
                | "Builds"
                | "node_modules"
                | "bin"
                | "obj"
                | "target"
                | "dist"
                | "Packages"
                | "UserSettings"
        )
}
fn scan(root: &Path, dir: &Path, out: &mut BTreeSet<PathBuf>) -> Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        if ignored(&item.file_name()) {
            continue;
        }
        let info = item.metadata()?;
        if info.file_attributes() & 0x400 != 0 {
            continue;
        }
        if info.is_dir() {
            scan(root, &item.path(), out)?;
        } else if info.is_file() && (source(&item.path()) || super::picture(&item.path())) {
            out.insert(item.path().strip_prefix(root)?.to_owned());
        }
    }
    Ok(())
}

struct Project {
    root: PathBuf,
    dir: PathBuf,
    watch: Option<Watch>,
    paths: BTreeSet<PathBuf>,
    scanned: Instant,
}
impl Project {
    fn update(&mut self) -> Result<()> {
        let changes = self.watch.as_mut().ok_or("Takip devre dışı")?.changes()?;
        for rel in changes {
            if rel.as_os_str().is_empty()
                || rel
                    .components()
                    .any(|c| !matches!(c,Component::Normal(n) if !ignored(n)))
            {
                continue;
            }
            let path = self.dir.join(&rel);
            let key = path.strip_prefix(&self.root)?;
            if !self.paths.remove(key) {
                let old: Vec<_> = self
                    .paths
                    .range(key.to_owned()..)
                    .take_while(|p| p.starts_with(key))
                    .cloned()
                    .collect();
                for entry in old {
                    self.paths.remove(&entry);
                }
            }
            let mut current = self.dir.clone();
            for part in rel.components() {
                current.push(part);
                match fs::symlink_metadata(&current) {
                    Ok(info) if info.file_attributes() & 0x400 != 0 => break,
                    Ok(info) if current == path => {
                        if info.is_dir() {
                            scan(&self.root, &path, &mut self.paths)?;
                        } else if info.is_file() && (source(&path) || super::picture(&path)) {
                            self.paths.insert(key.to_owned());
                        }
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Index(Vec<Project>);
impl Index {
    pub fn changed(&self, root: &Path) -> bool {
        self.0.iter().find(|p| p.root == root).is_none_or(|p| {
            p.watch.as_ref().map_or_else(
                || p.scanned.elapsed() > Duration::from_secs(3),
                Watch::ready,
            )
        })
    }
    pub fn files(&mut self, root: &Path, force: bool) -> Result<Vec<PathBuf>> {
        let dir = root.to_owned();
        if fs::symlink_metadata(&dir)?.file_attributes() & 0x400 != 0 {
            return Err("Bağlantı klasörü dizine alınamaz".into());
        }
        let cached = self
            .0
            .iter()
            .position(|p| p.root == root)
            .map(|i| self.0.remove(i));
        let p = if let Some(mut p) = cached
            && !force
            && p.dir == dir
            && p.update().is_ok()
        {
            p
        } else {
            let watch = Watch::start(&dir).ok();
            let mut paths = BTreeSet::new();
            scan(root, &dir, &mut paths)?;
            Project {
                root: root.to_owned(),
                dir,
                watch,
                paths,
                scanned: Instant::now(),
            }
        };
        let mut list: Vec<_> = p.paths.iter().cloned().collect();
        list.sort_by_key(|x| !x.to_string_lossy().contains("_GAME"));
        if self.0.len() == 2 {
            self.0.remove(0);
        }
        self.0.push(p);
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn watches_creates_renames_deletes_and_skips_builds() {
        let root = std::env::temp_dir().join(format!("nt-watch-index-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let assets = root.join("Assets");
        fs::create_dir(&assets).unwrap();
        let mut index = Index::default();
        assert!(index.files(&root, false).unwrap().is_empty());
        let initial = index.0[0].scanned;
        assert!(index.0[0].watch.is_some());
        assert!(!index.changed(&root));
        let check = |idx: &mut Index, expected: Vec<PathBuf>| {
            for _ in 0..100 {
                if idx.changed(&root) && idx.files(&root, false).unwrap() == expected {
                    assert_eq!(idx.0[0].scanned, initial);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("Expected {expected:?}, found {:?}", idx.0[0].paths);
        };
        fs::write(root.join("notes.md"), "abc").unwrap();
        fs::write(assets.join("Icon.png"), "").unwrap();
        check(
            &mut index,
            vec![PathBuf::from("Assets/Icon.png"), PathBuf::from("notes.md")],
        );
        fs::remove_file(root.join("notes.md")).unwrap();
        fs::remove_file(assets.join("Icon.png")).unwrap();
        check(&mut index, vec![]);
        fs::create_dir(assets.join("Library")).unwrap();
        fs::write(assets.join("Library/generated.cs"), "").unwrap();
        fs::create_dir(assets.join("First")).unwrap();
        fs::write(assets.join("First/Ş.cs"), "").unwrap();
        check(&mut index, vec![PathBuf::from("Assets/First/Ş.cs")]);
        fs::rename(assets.join("First"), assets.join("Next")).unwrap();
        check(&mut index, vec![PathBuf::from("Assets/Next/Ş.cs")]);
        fs::remove_file(assets.join("Next/Ş.cs")).unwrap();
        check(&mut index, vec![]);
        drop(index);
        fs::remove_file(assets.join("Library/generated.cs")).unwrap();
        fs::remove_dir(assets.join("Library")).unwrap();
        fs::remove_dir(assets.join("Next")).unwrap();
        fs::remove_dir(assets).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
