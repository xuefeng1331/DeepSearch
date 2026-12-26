//! Parallel disk scan into a flat tree.
use rayon::Scope;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, OsStr};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirEntryExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    Video,
    Archive,
    Image,
    Audio,
    Document,
    Code,
    Program,
    Other,
}

impl Kind {
    pub const ALL: [Kind; 8] =
        [Kind::Video, Kind::Archive, Kind::Image, Kind::Audio, Kind::Document, Kind::Code, Kind::Program, Kind::Other];

    pub fn label(self) -> &'static str {
        ["Video", "Archives", "Images", "Audio", "Documents", "Code", "Programs", "Other"][self as usize]
    }

    fn of(name: &[u8], executable: bool) -> Kind {
        let dot = name.iter().rposition(|&b| b == b'.').filter(|&i| i > 0);
        let Some(dot) = dot else { return if executable { Kind::Program } else { Kind::Other } };
        let mut ext = [0u8; 10];
        let raw = &name[dot + 1..];
        if raw.len() <= ext.len() {
            ext[..raw.len()].copy_from_slice(raw);
            ext.make_ascii_lowercase();
        }
        match &ext[..raw.len().min(ext.len())] {
            b"mp4" | b"mkv" | b"webm" | b"avi" | b"mov" | b"wmv" | b"flv" | b"m4v" | b"mpg" | b"mpeg" | b"m2ts" | b"ogv" => Kind::Video,
            b"zip" | b"7z" | b"rar" | b"gz" | b"xz" | b"zst" | b"bz2" | b"tar" | b"tgz" | b"txz" | b"lz4" | b"iso" | b"img"
            | b"qcow2" | b"vdi" | b"vmdk" | b"deb" | b"rpm" | b"apk" | b"jar" | b"pack" | b"crate" | b"squashfs" | b"cab" => Kind::Archive,
            b"jpg" | b"jpeg" | b"png" | b"gif" | b"webp" | b"avif" | b"heic" | b"bmp" | b"tif" | b"tiff" | b"svg" | b"psd"
            | b"xcf" | b"kra" | b"raw" | b"dng" | b"cr2" | b"nef" | b"ico" | b"dds" | b"jxl" => Kind::Image,
            b"mp3" | b"flac" | b"ogg" | b"opus" | b"wav" | b"m4a" | b"aac" | b"wma" | b"aiff" | b"ape" | b"mid" => Kind::Audio,
            b"pdf" | b"doc" | b"docx" | b"odt" | b"xls" | b"xlsx" | b"ods" | b"ppt" | b"pptx" | b"odp" | b"epub" | b"txt"
            | b"md" | b"csv" | b"rtf" | b"tex" | b"djvu" | b"mobi" => Kind::Document,
            b"rs" | b"c" | b"h" | b"cpp" | b"hpp" | b"cc" | b"py" | b"js" | b"ts" | b"tsx" | b"jsx" | b"go" | b"java"
            | b"kt" | b"lua" | b"sh" | b"html" | b"css" | b"scss" | b"json" | b"toml" | b"yaml" | b"yml" | b"xml" | b"qml"
            | b"rb" | b"php" | b"swift" | b"vue" | b"sql" | b"map" | b"pyc" | b"mjs" | b"cs" => Kind::Code,
            b"so" | b"exe" | b"dll" | b"msi" | b"appimage" | b"a" | b"o" | b"ko" | b"rlib" | b"rmeta" | b"bin" | b"wasm"
            | b"node" | b"class" | b"dylib" | b"sys" => Kind::Program,
            // libc.so.6 and python3.12, but not game data that Wine marks executable
            _ if name.windows(4).any(|w| w == b".so.") || (executable && raw.iter().all(u8::is_ascii_digit)) => Kind::Program,
            _ => Kind::Other,
        }
    }
}

pub struct Progress {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    pub fn new() -> Self {
        Progress { files: AtomicU64::new(0), bytes: AtomicU64::new(0), cancel: AtomicBool::new(false) }
    }
}

#[derive(Clone)]
pub struct Node {
    /// space used on disk
    pub size: u64,
    name_at: u64,
    pub parent: u32,
    first: u32,
    count: u32,
    /// files inside; 1 for a file
    pub files: u32,
    name_len: u16,
    pub is_dir: bool,
    pub kind: Kind,
    /// moved to the Trash since the scan
    pub gone: bool,
}

/// Node 0 is the scanned folder. The children of a folder sit next to each other, after the folder, biggest first.
#[derive(Clone)]
pub struct Tree {
    pub root: PathBuf,
    pub nodes: Vec<Node>,
    names: Vec<u8>,
    pub unreadable: Vec<PathBuf>,
    pub took: std::time::Duration,
}

impl Tree {
    pub fn name(&self, n: u32) -> Cow<'_, str> {
        String::from_utf8_lossy(self.name_bytes(n))
    }

    fn name_bytes(&self, n: u32) -> &[u8] {
        let node = &self.nodes[n as usize];
        &self.names[node.name_at as usize..][..node.name_len as usize]
    }

    pub fn path(&self, n: u32) -> PathBuf {
        let mut chain = Vec::new();
        let mut at = n;
        while at != 0 {
            chain.push(at);
            at = self.nodes[at as usize].parent;
        }
        let mut path = self.root.clone();
        path.extend(chain.iter().rev().map(|&c| OsStr::from_bytes(self.name_bytes(c))));
        path
    }

    /// What is still in folder `n`, biggest first.
    pub fn children(&self, n: u32) -> Vec<u32> {
        let node = &self.nodes[n as usize];
        let mut out: Vec<u32> = (node.first..node.first + node.count).filter(|&c| !self.nodes[c as usize].gone).collect();
        // only out of order after something was trashed
        let size = |c: &u32| std::cmp::Reverse(self.nodes[*c as usize].size);
        if !out.is_sorted_by_key(size) {
            out.sort_by_key(size);
        }
        out
    }

    /// Takes `n` and everything in it out of the tree and the totals.
    pub fn remove(&mut self, n: u32) {
        let (size, files) = (self.nodes[n as usize].size, self.nodes[n as usize].files);
        let mut at = n;
        while at != 0 {
            at = self.nodes[at as usize].parent;
            self.nodes[at as usize].size -= size;
            self.nodes[at as usize].files -= files;
        }
        let mut todo = vec![n];
        while let Some(n) = todo.pop() {
            let node = &mut self.nodes[n as usize];
            node.gone = true;
            todo.extend(node.first..node.first + node.count);
        }
    }

    fn live_files(&self) -> impl Iterator<Item = (u32, &Node)> {
        self.nodes.iter().enumerate().filter(|(_, n)| !n.is_dir && !n.gone).map(|(i, n)| (i as u32, n))
    }

    pub fn largest_files(&self, max: usize) -> Vec<u32> {
        let mut all: Vec<u32> = self.live_files().map(|(i, _)| i).collect();
        let key = |i: &u32| (std::cmp::Reverse(self.nodes[*i as usize].size), *i);
        if all.len() > max {
            all.select_nth_unstable_by_key(max, key);
            all.truncate(max);
        }
        all.sort_unstable_by_key(key);
        all
    }

    pub fn kind_totals(&self) -> [u64; 8] {
        let mut totals = [0; 8];
        for (_, n) in self.live_files() {
            totals[n.kind as usize] += n.size;
        }
        totals
    }
}

struct FoundFile {
    size: u64,
    name_at: u32,
    name_len: u16,
    kind: Kind,
}

struct FoundDir {
    id: u32,
    parent: u32,
    name: Vec<u8>,
    own_size: u64,
    files: Vec<FoundFile>,
    names: Vec<u8>,
}

struct Walk<'a> {
    progress: &'a Progress,
    /// every mount point; true when it shows the scanned filesystem again
    mounts: HashMap<PathBuf, bool>,
    btrfs: bool,
    next_id: AtomicU32,
    dirs: Mutex<Vec<FoundDir>>,
    unreadable: Mutex<Vec<PathBuf>>,
    /// (device, inode) of hard-linked files and subvolumes already counted
    seen: Mutex<HashSet<(u64, u64)>>,
}

struct Job {
    path: PathBuf,
    id: u32,
    parent: u32,
    name: Vec<u8>,
    own_size: u64,
    dev: u64,
}

/// Scans `root`, staying on its filesystem. `None` when cancelled.
pub fn scan(root: &Path, progress: &Progress) -> io::Result<Option<Tree>> {
    let start = std::time::Instant::now();
    let root = root.canonicalize()?;
    std::fs::read_dir(&root)?;
    let meta = root.metadata()?;
    let all = mounts();
    // the last mount on a path hides the earlier ones
    let home = all.iter().filter(|m| root.starts_with(&m.path)).max_by_key(|m| m.path.components().count());
    let walk = Walk {
        progress,
        btrfs: home.is_some_and(|m| m.fstype == "btrfs"),
        mounts: all.iter().map(|m| (m.path.clone(), home.is_some_and(|h| h.dev == m.dev))).collect(),
        next_id: AtomicU32::new(1),
        dirs: Mutex::default(),
        unreadable: Mutex::default(),
        seen: Mutex::new(HashSet::from([(meta.dev(), meta.ino())])),
    };
    let job = Job { path: root.clone(), id: 0, parent: 0, name: Vec::new(), own_size: meta.blocks() * 512, dev: meta.dev() };
    // more threads than cores: on a cold cache they mostly wait for the disk
    let threads = std::thread::available_parallelism().map_or(8, |n| n.get() * 2);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(io::Error::other)?;
    pool.scope(|s| visit(s, &walk, job));
    if progress.cancel.load(Relaxed) {
        return Ok(None);
    }
    let mut unreadable = walk.unreadable.into_inner().unwrap();
    unreadable.sort();
    let mut tree = build(root, walk.dirs.into_inner().unwrap(), unreadable);
    tree.took = start.elapsed();
    Ok(Some(tree))
}

fn visit<'s>(scope: &Scope<'s>, walk: &'s Walk<'s>, job: Job) {
    if walk.progress.cancel.load(Relaxed) {
        return;
    }
    let mut found = FoundDir { id: job.id, parent: job.parent, name: job.name, own_size: job.own_size, files: Vec::new(), names: Vec::new() };
    let mut bytes = found.own_size;
    match std::fs::read_dir(&job.path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {} // deleted meanwhile
        Err(_) => walk.unreadable.lock().unwrap().push(job.path.clone()),
        Ok(entries) => {
            for entry in entries {
                let Ok(entry) = entry else {
                    walk.unreadable.lock().unwrap().push(job.path.clone());
                    break;
                };
                // checked before the stat, which could hang on a dead network mount
                let mount = if entry.file_type().is_ok_and(|t| t.is_dir()) { walk.mounts.get(&entry.path()) } else { None };
                if mount == Some(&false) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                let size = meta.blocks() * 512;
                let name = entry.file_name().into_vec();
                if meta.is_dir() {
                    // a second mount of this filesystem is a btrfs subvolume (inode 256) or a bind mount of a folder
                    // that is counted where it really is
                    if mount.is_some() && !(walk.btrfs && meta.ino() == 256) {
                        continue;
                    }
                    if (mount.is_some() || meta.dev() != job.dev) && !walk.seen.lock().unwrap().insert((meta.dev(), meta.ino())) {
                        continue;
                    }
                    let id = walk.next_id.fetch_add(1, Relaxed);
                    let job = Job { path: entry.path(), id, parent: job.id, name, own_size: size, dev: meta.dev() };
                    scope.spawn(move |s| visit(s, walk, job));
                    continue;
                }
                if meta.nlink() > 1 && !walk.seen.lock().unwrap().insert((meta.dev(), entry.ino())) {
                    continue;
                }
                bytes += size;
                found.files.push(FoundFile {
                    size,
                    name_at: found.names.len() as u32,
                    name_len: name.len() as u16,
                    kind: Kind::of(&name, meta.is_file() && meta.mode() & 0o111 != 0),
                });
                found.names.extend(name);
            }
        }
    }
    walk.progress.files.fetch_add(found.files.len() as u64, Relaxed);
    walk.progress.bytes.fetch_add(bytes, Relaxed);
    walk.dirs.lock().unwrap().push(found);
}

fn build(root: PathBuf, mut dirs: Vec<FoundDir>, unreadable: Vec<PathBuf>) -> Tree {
    enum Child {
        Dir(u32),
        File(u32),
    }
    dirs.sort_unstable_by_key(|d| d.id);
    // a folder's id is always higher than its parent's, so going backwards adds up from the leaves
    let mut size: Vec<u64> = dirs.iter().map(|d| d.own_size + d.files.iter().map(|f| f.size).sum::<u64>()).collect();
    let mut files: Vec<u32> = dirs.iter().map(|d| d.files.len() as u32).collect();
    let mut subdirs: Vec<Vec<u32>> = vec![Vec::new(); dirs.len()];
    for id in (1..dirs.len()).rev() {
        let parent = dirs[id].parent as usize;
        size[parent] += size[id];
        files[parent] += files[id];
        subdirs[parent].push(id as u32);
    }
    let total = dirs.len() + dirs.iter().map(|d| d.files.len()).sum::<usize>();
    let mut names = Vec::with_capacity(dirs.iter().map(|d| d.name.len() + d.names.len()).sum());
    let mut nodes = Vec::with_capacity(total);
    nodes.push(Node {
        size: size[0], name_at: 0, parent: 0, first: 0, count: 0, files: files[0], name_len: 0, is_dir: true, kind: Kind::Other, gone: false,
    });
    // folders whose children still have to be written: (folder id, node)
    let mut queue = std::collections::VecDeque::from([(0u32, 0u32)]);
    let mut children: Vec<(u64, Child)> = Vec::new();
    while let Some((id, node)) = queue.pop_front() {
        let dir = &dirs[id as usize];
        children.extend(subdirs[id as usize].iter().map(|&d| (size[d as usize], Child::Dir(d))));
        children.extend(dir.files.iter().enumerate().map(|(i, f)| (f.size, Child::File(i as u32))));
        children.sort_by_key(|c| std::cmp::Reverse(c.0));
        nodes[node as usize].first = nodes.len() as u32;
        nodes[node as usize].count = children.len() as u32;
        for (bytes, child) in children.drain(..) {
            let (name, files, is_dir, kind) = match child {
                Child::Dir(d) => {
                    queue.push_back((d, nodes.len() as u32));
                    (&dirs[d as usize].name[..], files[d as usize], true, Kind::Other)
                }
                Child::File(i) => {
                    let f = &dir.files[i as usize];
                    (&dir.names[f.name_at as usize..][..f.name_len as usize], 1, false, f.kind)
                }
            };
            nodes.push(Node {
                size: bytes, name_at: names.len() as u64, parent: node, first: 0, count: 0, files, name_len: name.len() as u16, is_dir, kind, gone: false,
            });
            names.extend_from_slice(name);
        }
    }
    Tree { root, nodes, names, unreadable, took: Default::default() }
}

struct Mount {
    dev: String,
    path: PathBuf,
    fstype: String,
    source: String,
}

fn mounts() -> Vec<Mount> {
    let text = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
    text.split(|&b| b == b'\n').filter_map(parse_mount).collect()
}

/// `36 35 98:0 /root /mount\040point rw,noatime shared:1 - ext4 /dev/sda1 rw`
fn parse_mount(line: &[u8]) -> Option<Mount> {
    let fields: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
    let dash = fields.iter().position(|f| *f == b"-")?;
    let text = |f: &[u8]| String::from_utf8_lossy(f).into_owned();
    // space, tab, newline and backslash are written as \ooo
    let raw = fields.get(4)?;
    let mut path = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let octal = (raw[i] == b'\\').then(|| raw.get(i + 1..i + 4)).flatten();
        match octal.and_then(|o| u8::from_str_radix(std::str::from_utf8(o).ok()?, 8).ok()) {
            Some(byte) => {
                path.push(byte);
                i += 4;
            }
            None => {
                path.push(raw[i]);
                i += 1;
            }
        }
    }
    Some(Mount {
        dev: text(fields.get(2)?),
        path: OsStr::from_bytes(&path).into(),
        fstype: text(fields.get(dash + 1)?),
        source: text(fields.get(dash + 2)?),
    })
}

#[derive(Clone, Debug)]
pub struct Drive {
    pub path: PathBuf,
    pub source: String,
    pub fstype: String,
    pub used: u64,
    pub total: u64,
}

/// Mounted disks, each once, at its shortest mount point.
pub fn drives() -> Vec<Drive> {
    let mut disks: Vec<Mount> = mounts().into_iter().filter(|m| (m.source.starts_with("/dev/") || m.fstype == "zfs") && m.fstype != "squashfs").collect();
    disks.sort_by_key(|m| m.path.as_os_str().len());
    let mut seen = HashSet::new();
    disks
        .into_iter()
        .filter(|m| seen.insert(m.dev.clone()))
        .filter_map(|m| {
            let (used, total) = usage(&m.path)?;
            Some(Drive { path: m.path, source: m.source, fstype: m.fstype, used, total })
        })
        .collect()
}

/// (used, total) bytes of the filesystem holding `path`.
pub fn usage(path: &Path) -> Option<(u64, u64)> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is NUL-terminated and `st` is only read after statvfs filled it
    let st = unsafe {
        if libc::statvfs(path.as_ptr(), st.as_mut_ptr()) != 0 {
            return None;
        }
        st.assume_init()
    };
    let block = st.f_frsize as u64;
    Some(((st.f_blocks - st.f_bfree) as u64 * block, st.f_blocks as u64 * block)).filter(|u| u.1 > 0)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::fs;

    /// a fresh folder: big/ (sub/300k.mp4, 100k.rs and a hard link to it), small.txt, a link loop, a locked folder
    pub fn sample(name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("deepsearch-{name}-{}", std::process::id()));
        fs::create_dir_all(dir.join("big/sub")).unwrap();
        fs::create_dir_all(dir.join("locked")).unwrap();
        fs::write(dir.join("big/sub/300k.mp4"), vec![1; 300 << 10]).unwrap();
        fs::write(dir.join("big/100k.rs"), vec![1; 100 << 10]).unwrap();
        fs::hard_link(dir.join("big/100k.rs"), dir.join("big/same.rs")).unwrap();
        fs::write(dir.join("small.txt"), vec![1; 8 << 10]).unwrap();
        std::os::unix::fs::symlink("..", dir.join("big/loop")).unwrap();
        fs::set_permissions(dir.join("locked"), fs::Permissions::from_mode(0)).unwrap();
        // delayed allocation reports 0 blocks until the data is written out
        std::process::Command::new("sync").arg("-f").arg(&dir).status().unwrap();
        dir
    }

    fn find(t: &Tree, name: &str) -> u32 {
        (0..t.nodes.len() as u32).find(|&n| t.name(n) == name).unwrap()
    }

    #[test]
    fn scans_adds_up_and_removes() {
        let dir = sample("scan");
        let mut t = scan(&dir, &Progress::new()).unwrap().unwrap();
        let du = std::process::Command::new("du").args(["-s", "-B1"]).arg(&dir).output().unwrap();
        let du: u64 = String::from_utf8_lossy(&du.stdout).split_whitespace().next().unwrap().parse().unwrap();
        assert_eq!(t.nodes[0].size, du);
        assert_eq!(t.nodes[0].files, 4); // the hard link counts once, the symlink is not followed
        assert_eq!(t.unreadable, [dir.join("locked")]);
        let video = find(&t, "300k.mp4");
        assert_eq!(t.path(video), dir.join("big/sub/300k.mp4"));
        assert_eq!(t.nodes[video as usize].kind, Kind::Video);
        assert_eq!(t.largest_files(1), [video]);
        assert_eq!(t.name(t.children(0)[0]), "big");

        let (before, gone) = (t.nodes[0].size, t.nodes[find(&t, "sub") as usize].size);
        t.remove(find(&t, "sub"));
        assert_eq!(t.nodes[0].size, before - gone);
        assert_eq!(t.nodes[0].files, 3);
        assert!(!t.largest_files(10).contains(&video));
        assert_eq!(t.kind_totals()[Kind::Video as usize], 0);
        fs::remove_dir(dir.join("locked")).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cancel_and_errors() {
        let p = Progress::new();
        p.cancel.store(true, Relaxed);
        assert!(scan(Path::new("/usr"), &p).unwrap().is_none());
        assert!(scan(Path::new("/no/such/folder"), &Progress::new()).is_err());
        assert!(scan(Path::new("/etc/passwd"), &Progress::new()).is_err());
    }

    #[test]
    fn mountinfo() {
        let m = parse_mount(br"36 35 0:31 /@home /mnt/my\040disk rw,noatime shared:1 - btrfs /dev/sda1 rw").unwrap();
        assert_eq!((m.dev.as_str(), m.path.as_path(), m.fstype.as_str()), ("0:31", Path::new("/mnt/my disk"), "btrfs"));
        assert!(parse_mount(b"").is_none());
    }

    #[test]
    fn kinds() {
        let of = |n: &str, x| Kind::of(n.as_bytes(), x);
        assert_eq!(of("A.MKV", false), Kind::Video);
        assert_eq!(of("libc.so.6", false), Kind::Program);
        assert_eq!(of(".bashrc", false), Kind::Other);
        assert_eq!(of("ls", true), Kind::Program);
        assert_eq!(of("python3.12", true), Kind::Program);
        assert_eq!(of("game.pak", true), Kind::Other);
        assert_eq!(of("x.averyveryverylongextension", false), Kind::Other);
        assert_eq!(of("trailing.", false), Kind::Other);
    }
}
