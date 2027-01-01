//! What takes the rights of an administrator. The window never has them. It
//! starts a small program with `pkexec`, which asks for the password once, and
//! talks to it through its input and output. That program has its own list of
//! places and looks at everything itself, so no request can make it change
//! anything else. Of other folders, it only tells what is in them and how
//! large that is.
use super::{
    activity::{self, Written},
    apps::{self, Kept},
    catalog::{self, Rule},
    engine::{self, Errand, ErrandFiles, ErrandResult, progress::Progress},
    health::smart,
    platform::files,
    spacemap::{
        Watch,
        closed::{self, Closed, Passed},
    },
    system::startup,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashMap,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
use zbus::{blocking::connection::Builder, zvariant::Value};

/// Where a package puts that program.
const PROGRAM: &str = "/usr/libexec/spaceclarity/administrator";
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// No message is longer than this.
const LONGEST: u32 = 1 << 30;

/// What the window asks for.
#[derive(Debug, Deserialize, Serialize)]
enum Request {
    /// What is in the place with this name on the other side's own list.
    Measure(String),
    Clean(Errand),
    /// Take off an app that is in the menu of this computer.
    Uninstall(String),
    /// Install the package in this file.
    Install(String),
    /// Let a service start with the computer, or only when it is needed.
    Service(String, bool),
    /// How much every program has written.
    Written,
    /// What a whole drive, such as `sda`, says about its condition.
    Drive(String),
    /// What is in folders that only an administrator can open.
    Folders(Closed),
    /// Leave the rest of what is being done. This has no reply of its own.
    Stop,
}

#[derive(Debug, Deserialize, Serialize)]
enum Reply {
    /// The first one, with the version.
    Ready(String),
    /// So much more is done.
    Advanced(u64),
    Measured(Option<ErrandFiles>),
    Cleaned(ErrandResult),
    Uninstalled(Option<Kept>),
    /// What the package manager ended with.
    Installed(Option<u32>),
    /// Whether the service was changed.
    Turned(bool),
    Written(Vec<Written>),
    Drive(Option<smart::Answer>),
    /// More from one of the folders, by its place on the list.
    Folder(u32, Vec<Passed>),
    /// That was everything in the folders.
    Read,
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// Each message has its length in front.
fn send(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let text = serde_axon::to_string(message).map_err(invalid)?;
    let length = u32::try_from(text.len()).ok();
    let length = length.filter(|length| *length <= LONGEST);
    let length = length.ok_or_else(|| invalid("The message is too long."))?;
    to.write_all(&length.to_le_bytes())?;
    to.write_all(text.as_bytes())?;
    to.flush()
}

/// The next message. `None` if the other side has ended.
fn receive<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<Option<T>> {
    let mut length = [0; 4];
    match from.read_exact(&mut length) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        result => result?,
    }
    let length = u32::from_le_bytes(length);
    if length > LONGEST {
        return Err(invalid("The message is too long."));
    }
    let mut text = String::new();
    from.take(length.into()).read_to_string(&mut text)?;
    if text.len() != length as usize {
        return Ok(None);
    }
    serde_axon::from_str(&text).map(Some).map_err(invalid)
}

/// The program on the other side, and the two ways to it.
struct Connection {
    child: Child,
    input: Arc<Mutex<BufWriter<ChildStdin>>>,
    output: BufReader<ChildStdout>,
}

static CONNECTION: Mutex<Option<Connection>> = Mutex::new(None);
static CONNECTED: AtomicBool = AtomicBool::new(false);
static IS_THIS: AtomicBool = AtomicBool::new(false);

/// Whether this is the program with these rights.
pub(crate) fn is_this() -> bool {
    IS_THIS.load(Ordering::Relaxed)
}

pub(crate) fn connected() -> bool {
    CONNECTED.load(Ordering::Acquire)
}

fn connection() -> MutexGuard<'static, Option<Connection>> {
    CONNECTION.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The program from the package, or the one beside this if it was built here.
fn program() -> io::Result<PathBuf> {
    let installed = Path::new(PROGRAM);
    if files::runs(installed) {
        return Ok(installed.to_owned());
    }
    let beside = std::env::current_exe()?.with_file_name("administrator");
    if files::runs(&beside) {
        return Ok(beside);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "Part of SpaceClarity is missing. Install it again.",
    ))
}

/// Get the rights of an administrator, unless they are there already. The
/// desktop asks for the password.
pub(crate) fn connect() -> io::Result<()> {
    let mut held = connection();
    if let Some(now) = held.as_mut()
        && matches!(now.child.try_wait(), Ok(None))
    {
        return Ok(());
    }
    CONNECTED.store(false, Ordering::Release);
    *held = None;
    let mut command = Command::new("pkexec");
    command.arg("--disable-internal-agent").arg(program()?);
    *held = Some(open(command)?);
    CONNECTED.store(true, Ordering::Release);
    Ok(())
}

/// Whether Linux lets this account do something without a password, which is
/// up to the computer. `false` if nobody can say.
pub(crate) fn needs_no_password(action: &str) -> bool {
    type Answer = (bool, bool, HashMap<String, String>);
    let ask = || {
        let limit = Duration::from_secs(5);
        let system = Builder::system().ok()?.method_timeout(limit);
        let system = system.build().ok()?;
        let this = Value::from(system.unique_name()?.as_str());
        let who = ("system-bus-name", HashMap::from([("name", this)]));
        let reply = system.call_method(
            Some("org.freedesktop.PolicyKit1"),
            "/org/freedesktop/PolicyKit1/Authority",
            Some("org.freedesktop.PolicyKit1.Authority"),
            "CheckAuthorization",
            &(who, action, HashMap::<&str, &str>::new(), 0_u32, ""),
        );
        let (allowed, _, _): Answer = reply.ok()?.body().deserialize().ok()?;
        Some(allowed)
    };
    ask().unwrap_or(false)
}

fn open(mut command: Command) -> io::Result<Connection> {
    let started = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = started.map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => {
            io::Error::new(error.kind(), "pkexec was not found. Install polkit.")
        }
        _ => error,
    })?;
    let gone = || io::Error::from(io::ErrorKind::BrokenPipe);
    let input = child.stdin.take().ok_or_else(gone)?;
    let mut output = BufReader::new(child.stdout.take().ok_or_else(gone)?);
    match receive(&mut output) {
        Ok(Some(Reply::Ready(version))) if version == VERSION => Ok(Connection {
            child,
            input: Arc::new(Mutex::new(BufWriter::new(input))),
            output,
        }),
        other => {
            drop(input);
            let _ = child.kill();
            let ended = child.wait()?;
            Err(match (ended.code(), other) {
                // `pkexec` ends like this without the right password.
                (Some(126 | 127), _) => io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "The password was not entered.",
                ),
                (_, Err(error)) => error,
                _ => invalid("Part of SpaceClarity is from another version. Install it again."),
            })
        }
    }
}

/// Ask for something and wait for the answer. `take` gets every reply until it
/// returns something.
fn talk<T>(
    request: &Request,
    cancel: &AtomicBool,
    mut take: impl FnMut(Reply) -> Option<T>,
) -> io::Result<T> {
    let mut held = connection();
    let result = match held.as_mut() {
        Some(connection) => talk_with(connection, request, cancel, &mut take),
        None => Err(io::ErrorKind::NotConnected.into()),
    };
    if result.is_err() {
        // Nobody knows what it would say next.
        CONNECTED.store(false, Ordering::Release);
        *held = None;
    }
    result
}

fn talk_with<T>(
    connection: &mut Connection,
    request: &Request,
    cancel: &AtomicBool,
    take: &mut dyn FnMut(Reply) -> Option<T>,
) -> io::Result<T> {
    let input = &connection.input;
    let write = |request: &Request| {
        send(
            &mut *input.lock().unwrap_or_else(PoisonError::into_inner),
            request,
        )
    };
    write(request)?;
    let (done, over) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            // Until the answer is there, see whether somebody wants to stop.
            let pause = Duration::from_millis(40);
            while over.recv_timeout(pause) == Err(mpsc::RecvTimeoutError::Timeout) {
                if cancel.load(Ordering::Relaxed) {
                    let _ = write(&Request::Stop);
                    return;
                }
            }
        });
        let result = loop {
            match receive(&mut connection.output) {
                Ok(Some(reply)) => {
                    if let Some(found) = take(reply) {
                        break Ok(found);
                    }
                }
                Ok(None) => break Err(io::ErrorKind::BrokenPipe.into()),
                Err(error) => break Err(error),
            }
        };
        drop(done);
        result
    })
}

/// What is in a place of the system. `None` if it can't be read.
pub(crate) fn measure(rule: &Rule, cancel: &AtomicBool) -> Option<ErrandFiles> {
    let request = Request::Measure(rule.id.clone());
    let found = talk(&request, cancel, |reply| match reply {
        Reply::Measured(files) => Some(files),
        _ => None,
    });
    found.ok().flatten()
}

/// Clean something of the system. `advance` hears how much more is done.
pub(crate) fn clean(
    errand: Errand,
    cancel: &AtomicBool,
    advance: impl Fn(u64),
) -> io::Result<ErrandResult> {
    talk(&Request::Clean(errand), cancel, |reply| match reply {
        Reply::Cleaned(result) => Some(result),
        Reply::Advanced(more) => {
            advance(more);
            None
        }
        _ => None,
    })
}

/// Take off an app that the package manager, Flatpak or Snap has for everybody.
pub(crate) fn uninstall(name: &str) -> Result<(), Kept> {
    connect()?;
    let request = Request::Uninstall(name.to_owned());
    // Nobody stops a package manager while it changes the computer.
    let kept = talk(&request, &AtomicBool::new(false), |reply| match reply {
        Reply::Uninstalled(kept) => Some(kept),
        _ => None,
    })?;
    kept.map_or(Ok(()), Err)
}

/// Install the package in a file for everybody. Returns what the package
/// manager ended with, if that is known.
pub(crate) fn install(path: &Path) -> io::Result<Option<u32>> {
    connect()?;
    let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let request = Request::Install(path.to_owned());
    talk(&request, &AtomicBool::new(false), |reply| match reply {
        Reply::Installed(code) => Some(code),
        _ => None,
    })
}

/// Ask for something that is only of use now. Nothing comes back without these
/// rights, and while something else is being done with them.
fn soon<T>(request: &Request, mut take: impl FnMut(Reply) -> Option<T>) -> Option<T> {
    if !connected() {
        return None;
    }
    let mut held = CONNECTION.try_lock().ok()?;
    let result = talk_with(held.as_mut()?, request, &AtomicBool::new(false), &mut take);
    if result.is_err() {
        CONNECTED.store(false, Ordering::Release);
        *held = None;
    }
    result.ok()
}

/// How much every program has written.
pub(crate) fn written() -> Vec<Written> {
    let all = soon(&Request::Written, |reply| match reply {
        Reply::Written(all) => Some(all),
        _ => None,
    });
    all.unwrap_or_default()
}

/// What a whole drive says about its condition.
pub(crate) fn drive(name: &str) -> Option<smart::Answer> {
    let answer = soon(&Request::Drive(name.to_owned()), |reply| match reply {
        Reply::Drive(answer) => Some(answer),
        _ => None,
    });
    answer.flatten()
}

/// Read folders that this account can't open. For each of them, what was found
/// in it comes back, or nothing. `advance` hears how much more is measured.
pub(crate) fn folders(
    closed: Closed,
    cancel: &AtomicBool,
    advance: impl Fn(u64),
) -> Vec<Option<Vec<Passed>>> {
    let count = closed.folders.len();
    let nothing = || (0..count).map(|_| None).collect();
    if !connected() {
        return nothing();
    }
    let mut found: Vec<Option<Vec<Passed>>> = nothing();
    let read = talk(&Request::Folders(closed), cancel, |reply| match reply {
        Reply::Folder(at, more) => {
            if let Some(folder) = found.get_mut(at as usize) {
                folder.get_or_insert_default().extend(more);
            }
            None
        }
        Reply::Advanced(more) => {
            advance(more);
            None
        }
        Reply::Read => Some(()),
        _ => None,
    });
    // Nobody knows what would have come after that.
    read.map_or_else(|_| nothing(), |()| found)
}

/// Turn a service of the computer on or off.
pub(crate) fn service(name: &str, on: bool) -> io::Result<()> {
    connect()?;
    let request = Request::Service(name.to_owned(), on);
    let turned = talk(&request, &AtomicBool::new(false), |reply| match reply {
        Reply::Turned(turned) => Some(turned),
        _ => None,
    })?;
    if turned {
        Ok(())
    } else {
        Err(io::Error::other("systemd did not change this service."))
    }
}

/// Do what the window asks for, until it ends. This is all that the program
/// with the rights of an administrator does.
#[allow(dead_code, reason = "the window never does this itself")]
pub(crate) fn serve() -> i32 {
    // SAFETY: the call has no conditions.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("SpaceClarity starts this program by itself.");
        return 2;
    }
    IS_THIS.store(true, Ordering::Relaxed);
    super::platform::allow_many_open_files();
    match answer(io::stdin(), io::stdout(), &catalog::system_places) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// Do something while another thread tells how much more of it is done.
fn telling<T>(
    done: &(dyn Fn() -> u64 + Sync),
    reply: &(dyn Fn(&Reply) -> io::Result<()> + Sync),
    work: impl FnOnce() -> T,
) -> T {
    let (end, over) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let (mut before, pause) = (0, Duration::from_millis(100));
            while over.recv_timeout(pause) == Err(mpsc::RecvTimeoutError::Timeout) {
                let now = done();
                if now > before {
                    let _ = reply(&Reply::Advanced(now - before));
                    before = now;
                }
            }
        });
        let result = work();
        drop(end);
        result
    })
}

fn answer(
    from: impl Read + Send + 'static,
    to: impl Write + Send,
    places: &dyn Fn(&AtomicBool) -> Vec<Rule>,
) -> io::Result<()> {
    let to = Mutex::new(BufWriter::new(to));
    let reply = |reply: &Reply| {
        send(
            &mut *to.lock().unwrap_or_else(PoisonError::into_inner),
            reply,
        )
    };
    reply(&Reply::Ready(VERSION.into()))?;
    let cancel = Arc::new(AtomicBool::new(false));
    let ended = Arc::new(AtomicBool::new(false));
    let (add, requests) = mpsc::channel();
    let (stop, over) = (cancel.clone(), ended.clone());
    std::thread::spawn(move || {
        let mut from = BufReader::new(from);
        while let Ok(Some(request)) = receive(&mut from) {
            if matches!(request, Request::Stop) {
                stop.store(true, Ordering::SeqCst);
            } else if add.send(request).is_err() {
                return;
            }
        }
        // The window has ended, so nobody wants the rest.
        over.store(true, Ordering::SeqCst);
        stop.store(true, Ordering::SeqCst);
    });
    for request in requests {
        cancel.store(false, Ordering::SeqCst);
        if ended.load(Ordering::SeqCst) {
            break;
        }
        match request {
            Request::Measure(id) => {
                let rules = places(&cancel);
                let rule = rules.iter().find(|rule| rule.id == id);
                let found = rule.and_then(|rule| engine::of_system(rule, &cancel));
                reply(&Reply::Measured(found.map(ErrandFiles::plain)))?;
            }
            Request::Clean(errand) => {
                let rules = places(&cancel);
                let progress = Progress::default();
                let done = || progress.snapshot().finished;
                let run = || errand.run(&rules, &cancel, &progress);
                let result = telling(&done, &reply, run);
                reply(&Reply::Cleaned(result))?;
            }
            Request::Folders(closed) => {
                let watch = Watch::default();
                let pass = |at: usize, some| reply(&Reply::Folder(at as u32, some));
                let read = || closed::read(closed, &cancel, &watch, pass);
                // One that couldn't be read stays closed for the window.
                let _ = telling(&|| watch.done(), &reply, read);
                reply(&Reply::Read)?;
            }
            Request::Uninstall(name) => {
                reply(&Reply::Uninstalled(apps::uninstall_here(&name).err()))?;
            }
            Request::Install(path) => {
                let code = catalog::old::install(Path::new(&path));
                reply(&Reply::Installed(code.ok()))?;
            }
            Request::Service(name, on) => {
                reply(&Reply::Turned(startup::turn_here(&name, on).is_ok()))?;
            }
            Request::Written => reply(&Reply::Written(activity::all_written()))?,
            Request::Drive(name) => reply(&Reply::Drive(smart::ask(&name)))?,
            Request::Stop => (),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn messages_arrive_as_they_were_sent() {
        let mut bytes = Vec::new();
        for request in [
            Request::Measure("System leftovers//var/cache/apt/archives".into()),
            Request::Stop,
        ] {
            send(&mut bytes, &request).unwrap();
        }
        send(&mut bytes, &Reply::Advanced(7)).unwrap();
        send(&mut bytes, &Reply::Measured(None)).unwrap();
        let mut from = bytes.as_slice();
        let first: Request = receive(&mut from).unwrap().unwrap();
        assert!(matches!(first, Request::Measure(id) if id.ends_with("/archives")));
        let second: Request = receive(&mut from).unwrap().unwrap();
        assert!(matches!(second, Request::Stop));
        let third: Reply = receive(&mut from).unwrap().unwrap();
        assert!(matches!(third, Reply::Advanced(7)));
        let fourth: Reply = receive(&mut from).unwrap().unwrap();
        assert!(matches!(fourth, Reply::Measured(None)));
        assert!(receive::<Reply>(&mut from).unwrap().is_none());
    }

    #[test]
    fn a_broken_or_endless_message_is_refused() {
        let mut long = &u32::MAX.to_le_bytes()[..];
        assert!(receive::<Request>(&mut long).is_err());
        let mut cut = &[9, 0, 0, 0, b'a'][..];
        assert!(receive::<Request>(&mut cut).unwrap().is_none());
        let mut nonsense = &[2, 0, 0, 0, b'{', b'{'][..];
        assert!(receive::<Request>(&mut nonsense).is_err());
        let mut signs = &[2, 0, 0, 0, 0xff, 0xfe][..];
        assert!(receive::<Request>(&mut signs).is_err());
    }

    #[test]
    fn only_places_on_its_own_list_are_looked_at() {
        let (window, other) = UnixStream::pair().unwrap();
        let end = window.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            let from = other.try_clone().unwrap();
            answer(from, other, &|_| Vec::new())
        });
        let mut window = window;
        let ready: Reply = receive(&mut window).unwrap().unwrap();
        assert!(matches!(ready, Reply::Ready(version) if version == VERSION));
        send(
            &mut window,
            &Request::Measure("System leftovers//etc".into()),
        )
        .unwrap();
        let reply: Reply = receive(&mut window).unwrap().unwrap();
        assert!(matches!(reply, Reply::Measured(None)));
        end.shutdown(std::net::Shutdown::Both).unwrap();
        server.join().unwrap().unwrap();
    }

    #[test]
    fn what_is_in_a_closed_folder_arrives_in_handfuls() {
        use std::os::unix::fs::MetadataExt;
        let root = crate::Core::tests_folder().join(format!("closed-{}", std::process::id()));
        let shut = root.join("shut/in");
        std::fs::create_dir_all(&shut).unwrap();
        for i in 0..9_000 {
            std::fs::write(shut.join(i.to_string()), "").unwrap();
        }
        let number = std::fs::metadata(root.join("shut")).unwrap().ino();
        let folder = |path: &str, number| closed::Folder {
            path: root.join(path).to_str().unwrap().to_owned(),
            number,
        };
        let closed = Closed {
            drive: None,
            folders: vec![
                folder("gone", 5),
                folder("shut", number),
                folder("shut/in", 7),
            ],
            without: Vec::new(),
        };
        let (mut window, other) = UnixStream::pair().unwrap();
        let end = window.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            let from = other.try_clone().unwrap();
            answer(from, other, &|_| Vec::new())
        });
        let ready: Reply = receive(&mut window).unwrap().unwrap();
        assert!(matches!(ready, Reply::Ready(_)));
        send(&mut window, &Request::Folders(closed)).unwrap();
        let (mut found, mut times) = (Vec::new(), 0);
        loop {
            match receive(&mut window).unwrap().unwrap() {
                // The others aren't there, or are something else by now.
                Reply::Folder(at, more) => {
                    assert_eq!(at, 1);
                    found.extend(more);
                    times += 1;
                }
                Reply::Advanced(_) => {}
                Reply::Read => break,
                other => panic!("{other:?}"),
            }
        }
        assert!(times >= 1, "{times}");
        assert_eq!(found.len(), 2);
        end.shutdown(std::net::Shutdown::Both).unwrap();
        server.join().unwrap().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_program_that_refuses_to_start_gives_no_rights() {
        for (program, kind) in [
            ("/bin/false", io::ErrorKind::InvalidData),
            ("/nonexistent/pkexec", io::ErrorKind::NotFound),
        ] {
            let error = open(Command::new(program)).err().unwrap();
            assert_eq!(error.kind(), kind, "{program}");
        }
        let mut refused = Command::new("/bin/sh");
        refused.args(["-c", "exit 126"]);
        let error = open(refused).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
