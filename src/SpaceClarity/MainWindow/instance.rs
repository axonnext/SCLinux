//! One window for each account. Starting SpaceClarity again only shows the one
//! that is there. Builds in different folders don't know each other.
use std::{
    env,
    fs::{self, File, TryLockError},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Write},
    os::{
        linux::net::SocketAddrExt,
        unix::{
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
            net::{SocketAddr, UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

/// Somebody has started it again.
static WANTED: AtomicBool = AtomicBool::new(false);
const SHOW: &[u8] = b"show";

/// As long as this is there, no other one starts.
pub(crate) struct Instance {
    name: String,
    over: Arc<AtomicBool>,
    listening: Option<JoinHandle<()>>,
    _lock: File,
}

impl Drop for Instance {
    fn drop(&mut self) {
        WANTED.store(false, Ordering::Release);
        self.over.store(true, Ordering::Release);
        // The thread that listens is waiting for somebody. It lets go of the
        // name before the lock opens, so the next start finds both free.
        if call(&self.name, b"").is_ok()
            && let Some(thread) = self.listening.take()
        {
            let _ = thread.join();
        }
    }
}

/// A folder that only this account can write to, and that is empty again when
/// the computer is started.
fn folder() -> io::Result<PathBuf> {
    let given = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    // SAFETY: the call has no conditions.
    let account = unsafe { libc::geteuid() };
    let own = |path: &Path| fs::metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == account);
    if let Some(given) = given.filter(|path| path.is_absolute() && own(path)) {
        return Ok(given);
    }
    let folder = env::temp_dir().join(format!("spaceclarity-{account}"));
    match fs::DirBuilder::new().mode(0o700).create(&folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => (),
    }
    let meta = fs::symlink_metadata(&folder)?;
    if !meta.is_dir() || meta.uid() != account || meta.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(folder)
}

/// What this account calls the SpaceClarity in this folder.
fn name(program: &Path) -> String {
    let mut hash = DefaultHasher::new();
    program.parent().hash(&mut hash);
    // SAFETY: the call has no conditions.
    let account = unsafe { libc::geteuid() };
    format!("spaceclarity-{account}-{:016x}", hash.finish())
}

/// Linux keeps these names in memory, so none is left behind.
fn address(name: &str) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(name)
}

/// Whether the program on the other side belongs to this account.
fn same_account(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut who = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the structure and its length stay here until the call returns,
    // and the other call has no conditions.
    unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut who).cast(),
            &mut length,
        ) == 0
            && who.uid == libc::geteuid()
    }
}

fn call(name: &str, message: &[u8]) -> io::Result<()> {
    let mut stream = UnixStream::connect_addr(&address(name)?)?;
    if !same_account(&stream) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(message)
}

fn listen(listener: &UnixListener, over: &AtomicBool) {
    for stream in listener.incoming() {
        if over.load(Ordering::Acquire) {
            return;
        }
        let Ok(mut stream) = stream else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        let mut text = Vec::new();
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let read = (&mut stream).take(64).read_to_end(&mut text);
        if same_account(&stream) && read.is_ok() && text == SHOW {
            WANTED.store(true, Ordering::Release);
        }
    }
}

fn enter_as(name: String, folder: &Path, wake: bool) -> io::Result<Option<Instance>> {
    let mut options = File::options();
    options.write(true).create(true).truncate(false).mode(0o600);
    let options = options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let lock = options.open(folder.join(&name).with_added_extension("lock"))?;
    // An account in a container can have the same number and the same network as
    // one outside it. They never have the same file.
    let meta = lock.metadata()?;
    let name = format!("{name}-{:x}-{:x}", meta.dev(), meta.ino());
    match lock.try_lock() {
        Ok(()) => (),
        Err(TryLockError::WouldBlock) => {
            if wake {
                call(&name, SHOW)?;
            }
            return Ok(None);
        }
        Err(TryLockError::Error(error)) => return Err(error),
    }
    let listener = UnixListener::bind_addr(&address(&name)?)?;
    let over = Arc::new(AtomicBool::new(false));
    let ended = over.clone();
    let listening = std::thread::Builder::new()
        .name("Other starts".into())
        .spawn(move || listen(&listener, &ended))?;
    Ok(Some(Instance {
        name,
        over,
        listening: Some(listening),
        _lock: lock,
    }))
}

/// Be the only one. `None` if there already is one, which then comes to the
/// front if `wake` says so.
pub(crate) fn enter(wake: bool) -> io::Result<Option<Instance>> {
    let program = env::var_os("APPIMAGE").map(PathBuf::from);
    let program = program.map_or_else(env::current_exe, Ok)?;
    enter_as(name(&program), &folder()?, wake)
}

/// Be the only one in the place of this program, so that nobody starts it.
/// `None` if it is open.
#[allow(dead_code, reason = "the uninstaller uses it")]
pub(crate) fn enter_for(program: &Path) -> io::Result<Option<Instance>> {
    enter_as(name(program), &folder()?, false)
}

/// Whether the window should come to the front. Each request counts once.
pub(crate) fn activation_requested() -> bool {
    WANTED.swap(false, Ordering::AcqRel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_second_start_wakes_the_first_one_and_a_quiet_one_does_not() {
        let folder = crate::Core::tests_folder();
        let name = format!("spaceclarity-test-{}", std::process::id());
        let enter = |wake| enter_as(name.clone(), &folder, wake).unwrap();
        let first = enter(false).expect("first instance");
        assert!(!activation_requested());
        assert!(enter(false).is_none());
        assert!(!activation_requested());
        assert!(enter(true).is_none());
        let until = Instant::now() + Duration::from_secs(5);
        while !activation_requested() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!activation_requested(), "a request counts once");
        // Nobody else can say anything.
        call(&first.name, b"something else").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!activation_requested());
        // The next one can start as soon as this one is over.
        let mut last = first;
        for _ in 0..50 {
            drop(last);
            last = enter(true).expect("next instance");
        }
        assert!(!activation_requested());
        // The same account in a container has a folder of its own.
        let container = folder.join(format!("{name}-container"));
        fs::create_dir(&container).unwrap();
        let other = enter_as(name.clone(), &container, true).unwrap();
        assert!(other.is_some() && !activation_requested());
        drop((last, other));
        fs::remove_dir_all(container).unwrap();
        let lock = folder.join(format!("{name}.lock"));
        assert!(lock.exists() && fs::remove_file(lock).is_ok());
    }

    #[test]
    fn programs_in_other_folders_are_others() {
        let one = name(Path::new("/usr/bin/spaceclarity"));
        assert_eq!(one, name(Path::new("/usr/bin/other")));
        assert_ne!(one, name(Path::new("/home/me/spaceclarity")));
        assert!(address(&one).is_ok());
        assert!(folder().unwrap().is_absolute());
    }
}
