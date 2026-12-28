//! One server for all the editors of a project. What an editor starts is only a relay: it starts the server in the background if
//! needed, and passes the messages. The server stops by itself, some time after the last editor.

use std::env;
use std::fs::{self, DirBuilder, File, TryLockError};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use lsp_server::{Connection, Message};

use crate::server::{Projects, folder_of};

/// How long the relay waits for the server that it has started.
const START: Duration = Duration::from_secs(10);

/// How often the server looks whether somebody is there.
const TICK: Duration = Duration::from_millis(50);

/// The socket of a project, its lock and what its server writes.
struct Place {
    socket: PathBuf,
    lock: PathBuf,
    log: PathBuf,
}

impl Place {
    /// Another program, or another place for ESP-IDF, needs another server.
    fn of(project: &Path) -> io::Result<Self> {
        let folder = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let folder = folder.filter(|path| path.is_absolute());
        let home = || Some(PathBuf::from(env::var_os("HOME")?).join(".cache"));
        let folder = folder
            .or_else(home)
            .ok_or(io::ErrorKind::NotFound)?
            .join("letoscope");
        let program = env::current_exe()?;
        let written = fs::metadata(&program)?;
        let mut hash = DefaultHasher::new();
        (
            project.canonicalize()?,
            &program,
            written.len(),
            written.modified()?,
        )
            .hash(&mut hash);
        for name in c_linker_load::VARIABLES {
            env::var_os(name).hash(&mut hash);
        }
        let name = format!("{:016x}", hash.finish());
        // The code that isn't saved goes through it: nobody else can look.
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)?;
        if fs::metadata(&folder)?.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
        }
        let file = |end: &str| folder.join(format!("{name}.{end}"));
        Ok(Self {
            socket: file("sock"),
            lock: file("lock"),
            log: file("log"),
        })
    }
}

/// One message, as it is: its header and its text. `None` at the end.
fn read_message(from: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut all = Vec::new();
    let mut length = 0;
    loop {
        let start = all.len();
        if from.read_until(b'\n', &mut all)? == 0 {
            return Ok(None);
        }
        let line = String::from_utf8_lossy(&all[start..]).to_ascii_lowercase();
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("content-length:") {
            length = value.trim().parse().map_err(io::Error::other)?;
        }
    }
    let start = all.len();
    all.resize(start + length, 0);
    from.read_exact(&mut all[start..])?;
    Ok(Some(all))
}

/// Whether a message is `exit`: then the server leaves because the editor asks for it.
fn is_exit(message: &[u8]) -> bool {
    /// The others are longer, or don't matter.
    const LONGEST: usize = 300;
    let text = String::from_utf8_lossy(&message[message.len().saturating_sub(LONGEST)..]);
    let text = text.replace(char::is_whitespace, "");
    message.len() < LONGEST && text.contains("\"method\":\"exit\"")
}

/// Passes the messages of an editor to the server of its project, that stays for `stay` after the last one. When it can't, the
/// editor gets its own server.
pub fn relay(stay: Duration) -> Result<(), String> {
    let mut input = BufReader::new(io::stdin());
    let first = read_message(&mut input).map_err(|error| error.to_string())?;
    let first = first.ok_or("the editor is gone")?;
    let folder = Message::read(&mut &first[..])
        .ok()
        .flatten()
        .and_then(|message| folder_of(&message));
    let server = folder.map(|folder| {
        let place = Place::of(&folder)?;
        connect(&folder, &place, stay)
    });
    let mut server = match server {
        Some(Ok(server)) => server,
        other => {
            if let Some(Err(error)) = other {
                eprintln!("letoscope: this editor has its own server: {error}");
            }
            return alone(first, input);
        }
    };
    let mut to_server = server.try_clone().map_err(|error| error.to_string())?;
    let is_leaving = Arc::new(AtomicUsize::new(0));
    let leaving = is_leaving.clone();
    thread::spawn(move || {
        let mut next = Ok(Some(first));
        while let Ok(Some(message)) = next {
            if is_exit(&message) {
                leaving.store(1, Ordering::Relaxed);
            }
            if to_server.write_all(&message).is_err() {
                return;
            }
            next = read_message(&mut input);
        }
        leaving.store(1, Ordering::Relaxed);
        let _ = to_server.shutdown(Shutdown::Write);
    });
    let mut output = io::stdout().lock();
    let mut part = vec![0; 1 << 16];
    loop {
        let length = server.read(&mut part).unwrap_or(0);
        let passed = output
            .write_all(&part[..length])
            .and_then(|()| output.flush());
        if length == 0 || passed.is_err() {
            break;
        }
    }
    let is_leaving = is_leaving.load(Ordering::Relaxed) == 1;
    is_leaving
        .then_some(())
        .ok_or("the server has stopped".into())
}

/// The server is in this program. The first message is already read.
fn alone(first: Vec<u8>, input: BufReader<io::Stdin>) -> Result<(), String> {
    let (inside, server) = Connection::memory();
    let Connection { sender, receiver } = inside;
    let mut input = BufReader::new(io::Cursor::new(first).chain(input));
    thread::spawn(move || {
        while let Ok(Some(message)) = Message::read(&mut input) {
            if sender.send(message).is_err() {
                return;
            }
        }
    });
    let writer = thread::spawn(move || {
        let mut output = io::stdout().lock();
        for message in receiver {
            if message.write(&mut output).is_err() {
                return;
            }
        }
    });
    let done = crate::serve(server);
    let _ = writer.join();
    done
}

/// A connection to the server of a project, for something that isn't an editor.
pub fn join(folder: &Path, stay: Duration) -> io::Result<Connection> {
    let stream = connect(folder, &Place::of(folder)?, stay)?;
    let (own, inside) = Connection::memory();
    let mut to_server = io::BufWriter::new(stream.try_clone()?);
    let closing = stream.try_clone()?;
    thread::spawn(move || {
        for message in inside.receiver {
            if message.write(&mut to_server).is_err() {
                return;
            }
        }
        let _ = closing.shutdown(Shutdown::Write);
    });
    let sender = inside.sender;
    thread::spawn(move || {
        let mut from_server = BufReader::new(stream);
        while let Ok(Some(message)) = Message::read(&mut from_server) {
            if sender.send(message).is_err() {
                return;
            }
        }
    });
    Ok(own)
}

fn connect(folder: &Path, place: &Place, stay: Duration) -> io::Result<UnixStream> {
    if let Ok(server) = UnixStream::connect(&place.socket) {
        return Ok(server);
    }
    let start = Instant::now();
    let mut last = start;
    spawn(folder, place, stay)?;
    loop {
        match UnixStream::connect(&place.socket) {
            Ok(server) => return Ok(server),
            Err(error) if start.elapsed() > START => return Err(error),
            Err(_) => thread::sleep(TICK / 10),
        }
        // The one that was there was stopping.
        if last.elapsed() > START / 5 {
            last = Instant::now();
            spawn(folder, place, stay)?;
        }
    }
}

/// Starts the server. It has its own group: what stops the editor doesn't stop it.
fn spawn(folder: &Path, place: &Place, stay: Duration) -> io::Result<()> {
    let mut server = Command::new(env::current_exe()?);
    server
        .arg("share")
        .arg(folder)
        .arg(stay.as_secs().to_string());
    server.stdin(Stdio::null()).stdout(Stdio::null());
    server.stderr(File::options().create(true).append(true).open(&place.log)?);
    server.process_group(0).spawn()?;
    Ok(())
}

/// The server of a project, for all its editors. It stops `stay` after the last one.
pub fn share(folder: &Path, stay: Duration) -> io::Result<()> {
    let place = Place::of(folder)?;
    let lock = File::options()
        .create(true)
        .append(true)
        .open(&place.lock)?;
    match lock.try_lock() {
        Ok(()) => {}
        // Another editor has started one at the same time.
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    // What the last one wrote says nothing any more.
    File::create(&place.log)?;
    let _ = fs::remove_file(&place.socket);
    let listener = UnixListener::bind(&place.socket)?;
    listener.set_nonblocking(true)?;
    let projects = Arc::new(Projects::default());
    let count = Arc::new(AtomicUsize::new(0));
    let receive = |editor: UnixStream| -> io::Result<()> {
        editor.set_nonblocking(false)?;
        count.fetch_add(1, Ordering::SeqCst);
        let (projects, count) = (projects.clone(), count.clone());
        thread::spawn(move || {
            if let Err(error) = talk(&projects, editor) {
                eprintln!("letoscope: {error}");
            }
            count.fetch_sub(1, Ordering::SeqCst);
        });
        Ok(())
    };
    let mut last = Instant::now();
    loop {
        match listener.accept() {
            Ok((editor, _)) => receive(editor)?,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(TICK),
            Err(error) => return Err(error),
        }
        if count.load(Ordering::SeqCst) > 0 {
            last = Instant::now();
        } else if last.elapsed() > stay {
            // Without its socket, nobody can come any more. But somebody can have come just before.
            let away = place.socket.with_extension("old");
            fs::rename(&place.socket, &away)?;
            match listener.accept() {
                Ok((editor, _)) => {
                    fs::rename(&away, &place.socket)?;
                    receive(editor)?;
                }
                Err(_) => return fs::remove_file(&away),
            }
        }
    }
}

fn talk(projects: &Projects, editor: UnixStream) -> Result<(), String> {
    let (inside, server) = Connection::memory();
    let Connection { sender, receiver } = inside;
    let from_editor = editor.try_clone().map_err(|error| error.to_string())?;
    thread::spawn(move || {
        let mut input = BufReader::new(from_editor);
        while let Ok(Some(message)) = Message::read(&mut input) {
            if sender.send(message).is_err() {
                return;
            }
        }
    });
    let to_editor = editor.try_clone().map_err(|error| error.to_string())?;
    let writer = thread::spawn(move || {
        let mut output = io::BufWriter::new(to_editor);
        for message in receiver {
            if message.write(&mut output).is_err() {
                return;
            }
        }
    });
    let done = projects.serve(server);
    // The last answers go first, then the relay sees that it is the end.
    let _ = writer.join();
    let _ = editor.shutdown(Shutdown::Both);
    done
}
