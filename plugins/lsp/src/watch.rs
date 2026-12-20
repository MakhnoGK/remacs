//! Servers hearing of their projects' files changing on disk (ADR 0096): a server is told
//! of the files it registered for (`workspace/didChangeWatchedFiles`), and restarted when
//! one of its `config-files` it did not register for changes, and started where one of
//! them appears for a server not running there. One watch per project root, on a thread
//! that sleeps until a file changes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{fs, iter, mem, thread};

use globset::{GlobBuilder, GlobMatcher};
use lsp_types::notification::{DidChangeWatchedFiles, Notification};
use lsp_types::{
    DidChangeWatchedFilesRegistrationOptions, FileChangeType, FileEvent, GlobPattern, OneOf,
    WatchKind,
};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode};
use remacs_config::rewatch;
use remacs_core::{Editor, Notifier};
use serde_json::Value;

use crate::LanguageServer;
use crate::client::{Client, Outgoing, SharedReplies, send_reply};
use crate::document::{self, Clients};
use crate::uri;

/// Changes that never quiet down, as a build writing files, are still heard after this
/// many delays.
const MAX_DELAYS: u32 = 5;

pub(crate) fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A registered glob, the changes it wants, and the directory its fixed start names, if
/// absolute.
type RegisteredGlob = (GlobMatcher, WatchKind, Option<PathBuf>);

/// The globs a server registered, by registration id.
#[derive(Default)]
pub(crate) struct Registered {
    registrations: Vec<(String, Vec<RegisteredGlob>)>,
    /// Counts the changes, to tell when the directories to watch may have changed.
    changes: u64,
}

pub(crate) type SharedRegistered = Arc<Mutex<Registered>>;

impl Registered {
    /// Keeps the file watchers `client/registerCapability`'s `params` register.
    pub(crate) fn register(&mut self, params: &Value) {
        let registrations = params["registrations"].as_array().into_iter().flatten();
        for registration in registrations.filter(|it| it["method"] == DidChangeWatchedFiles::METHOD)
        {
            let options = registration["registerOptions"].clone();
            let Ok(options) =
                serde_json::from_value::<DidChangeWatchedFilesRegistrationOptions>(options)
            else {
                continue;
            };
            let globs = (options.watchers.into_iter())
                .filter_map(|watcher| {
                    let (pattern, base) = match watcher.glob_pattern {
                        GlobPattern::String(pattern) => {
                            let base = fixed_start(&pattern);
                            (pattern, base)
                        }
                        GlobPattern::Relative(relative) => {
                            let base = match &relative.base_uri {
                                OneOf::Left(folder) => &folder.uri,
                                OneOf::Right(uri) => uri,
                            };
                            let base = uri::to_path(base)?;
                            let escaped = globset::escape(&base.to_string_lossy());
                            (format!("{escaped}/{}", relative.pattern), Some(base))
                        }
                    };
                    Some((glob(&pattern)?, watcher.kind.unwrap_or(WatchKind::all()), base))
                })
                .collect();
            let id = registration["id"].as_str().unwrap_or_default().to_owned();
            // rust-analyzer registers again under the same id when its workspace reloads.
            self.registrations.retain(|(known, _)| *known != id);
            self.registrations.push((id, globs));
            self.changes += 1;
        }
    }

    /// Drops the registrations `client/unregisterCapability`'s `params` name.
    pub(crate) fn unregister(&mut self, params: &Value) {
        // Misspelt so in the protocol.
        for gone in params["unregisterations"].as_array().into_iter().flatten() {
            self.registrations.retain(|(id, _)| gone["id"] != *id);
            self.changes += 1;
        }
    }

    fn globs(&self) -> impl Iterator<Item = &RegisteredGlob> {
        self.registrations.iter().flat_map(|(_, globs)| globs)
    }

    fn wants(&self, path: &Path, kind: WatchKind) -> bool {
        self.globs().any(|(glob, kinds, _)| kinds.contains(kind) && glob.is_match(path))
    }

    /// The directories the globs lie in, where they name them.
    fn bases(&self) -> impl Iterator<Item = &Path> {
        self.globs().filter_map(|(_, _, base)| base.as_deref())
    }
}

/// The directory a glob's fixed start names, if absolute: `/a/b` of `/a/b/**/*.rs`.
fn fixed_start(pattern: &str) -> Option<PathBuf> {
    let has_glob = |text: &str| text.contains(['*', '?', '[', '{']);
    // shortcut: a whole path is not watched, as rust-analyzer's own config directory,
    // whose parent is all of `~/Library/Application Support`; watch such a path alone,
    // not recursively, if missed.
    if !has_glob(pattern) {
        return None;
    }
    let directory =
        Path::new(pattern).ancestors().find(|directory| !has_glob(&directory.to_string_lossy()))?;
    directory.is_absolute().then(|| directory.to_path_buf())
}

/// Those of `directories` not inside another of them.
fn outermost(mut directories: Vec<PathBuf>) -> Vec<PathBuf> {
    // Sorted, a directory comes right before those inside it.
    directories.sort();
    let mut kept: Vec<PathBuf> = Vec::new();
    for directory in directories {
        if !kept.last().is_some_and(|last| directory.starts_with(last)) {
            kept.push(directory);
        }
    }
    kept
}

/// `path` as the system names it, e.g. macOS's `/private/var`.
fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// `*` within a name, `**` across directories, as LSP globs go.
pub(crate) fn glob(pattern: &str) -> Option<GlobMatcher> {
    let glob = GlobBuilder::new(pattern).literal_separator(true).build().ok()?;
    Some(glob.compile_matcher())
}

/// A running server as the watch's thread sees it.
struct Route {
    name: &'static str,
    root: PathBuf,
    /// The root as the system names it, as some report changes, e.g. macOS under
    /// `/private`.
    canonical: PathBuf,
    /// Relative to the root.
    config: Vec<GlobMatcher>,
    /// Directories outside the root the server registered for, as it and the system name
    /// them; e.g. rust-analyzer's path dependency in `../shared`.
    outside: Vec<(PathBuf, PathBuf)>,
    registered: SharedRegistered,
    replies: SharedReplies,
}

impl Route {
    /// `path` as the server names it, if in the root or a directory outside it.
    fn place(&self, path: &Path) -> Option<PathBuf> {
        let outside = self.outside.iter().map(|(named, canonical)| (named, canonical));
        iter::once((&self.root, &self.canonical)).chain(outside).find_map(|(named, canonical)| {
            let relative = path.strip_prefix(canonical).or_else(|_| path.strip_prefix(named));
            Some(named.join(relative.ok()?))
        })
    }
}

/// Between the editor and the watch's thread.
#[derive(Default)]
struct Shared {
    routes: Vec<Route>,
    delay: Duration,
    /// Servers to restart, by name and root, with the file that changed; until the editor
    /// takes them.
    restarts: HashMap<(&'static str, PathBuf), PathBuf>,
    /// Every server with config files, by name, with their globs.
    waiting: Vec<(&'static str, Vec<GlobMatcher>)>,
    /// Servers not running at a watched root where one of their config files appeared,
    /// by name and root; until the editor takes them.
    appeared: HashSet<(&'static str, PathBuf)>,
}

/// Watches the project roots of the running servers, and the directories outside them
/// they registered for.
#[derive(Default)]
pub(crate) struct ProjectWatch {
    shared: Arc<Mutex<Shared>>,
    /// None while no server runs, which ends its thread.
    watcher: Option<RecommendedWatcher>,
    watched: HashSet<PathBuf>,
    /// The clients routed to, to tell when those running change.
    clients: Vec<Weak<Client>>,
    /// Their registrations' changes, summed, to tell when those change.
    registrations: u64,
}

/// Post-command hook: restarts the servers whose config files changed, has those whose
/// config files appeared tried again, and watches the roots of those running.
pub(crate) fn sync(editor: &mut Editor, servers: &[LanguageServer]) {
    let delay = editor.plugin_state::<Clients>().settings().watch_delay();
    let (restarts, appeared) = {
        let mut shared = lock(&editor.plugin_state::<ProjectWatch>().shared);
        shared.delay = delay;
        (mem::take(&mut shared.restarts), mem::take(&mut shared.appeared))
    };
    for ((name, root), file) in &restarts {
        // One that exited meanwhile stays stopped, as `report_exits` said.
        if document::restart_at(editor, name, root) {
            let file = file.strip_prefix(root).unwrap_or(file).display();
            editor.set_done(format!("Restarted {name}: {file} changed"));
        }
    }
    let mut again = !restarts.is_empty();
    for (name, root) in &appeared {
        again |= document::reconsider(editor, name, root);
    }
    if again {
        // The next sync starts them.
        editor.notifier()();
    }
    follow(editor, servers);
}

/// Routes changes to the servers running now, if they or their registrations changed
/// since the last call.
fn follow(editor: &mut Editor, servers: &[LanguageServer]) {
    let notifier = editor.notifier();
    let mut watch = mem::take(editor.plugin_state::<ProjectWatch>());
    let clients = editor.plugin_state::<Clients>();
    let registrations =
        clients.running_servers().map(|(_, _, client)| lock(&client.listener().0).changes).sum();
    let unchanged = registrations == watch.registrations
        && clients.running_servers().count() == watch.clients.len()
        && clients.running_servers().all(|(_, _, client)| {
            watch.clients.iter().any(|known| known.as_ptr() == Rc::as_ptr(client))
        });
    if unchanged {
        *editor.plugin_state::<ProjectWatch>() = watch;
        return;
    }
    watch.registrations = registrations;
    let routes: Vec<Route> = clients
        .running_servers()
        .map(|(name, root, client)| {
            let server = servers.iter().find(|server| server.name == name);
            let (registered, replies) = client.listener();
            // shortcut: a directory holding the root, like `/` of `/**/*.rs`, is left
            // unwatched, so its files outside the root are never told; watch it alone,
            // not recursively, if a server is seen to need that.
            let outside = (lock(&registered).bases())
                .filter(|base| !base.starts_with(root) && !root.starts_with(base))
                .map(Path::to_path_buf)
                .collect();
            let outside = (outermost(outside).into_iter())
                .map(|base| {
                    let canonical = canonical(&base);
                    (base, canonical)
                })
                .collect();
            Route {
                name,
                root: root.to_path_buf(),
                canonical: canonical(root),
                config: server.map(config_globs).unwrap_or_default(),
                outside,
                registered,
                replies,
            }
        })
        .collect();
    let waiting = (servers.iter())
        .filter(|server| !server.config_files.is_empty())
        .map(|server| (server.name, config_globs(server)))
        .collect();
    watch.clients = clients.running_servers().map(|(_, _, client)| Rc::downgrade(client)).collect();
    // shortcut: only running servers' roots are watched, so a first config file in a
    // project where no server runs yet starts nothing until `lsp-restart`; watch the roots
    // of open files too if that is missed.
    let directories = routes.iter().flat_map(|route| {
        iter::once(route.root.clone()).chain(route.outside.iter().map(|(named, _)| named.clone()))
    });
    let watched: HashSet<PathBuf> = outermost(directories.collect()).into_iter().collect();
    if watched.is_empty() {
        watch.watcher = None;
    } else if watch.watcher.is_none() {
        watch.watched.clear();
        match start(&watch.shared, notifier) {
            Ok(watcher) => watch.watcher = Some(watcher),
            Err(error) => editor.set_error(format!("Watching projects for servers: {error}")),
        }
    }
    if let Some(watcher) = &mut watch.watcher {
        // A directory gone meanwhile stays unwatched; its servers have nothing left to
        // hear of.
        rewatch(watcher, &watch.watched, &watched, RecursiveMode::Recursive);
    }
    watch.watched = watched;
    let mut shared = lock(&watch.shared);
    (shared.routes, shared.waiting) = (routes, waiting);
    drop(shared);
    *editor.plugin_state::<ProjectWatch>() = watch;
}

fn config_globs(server: &LanguageServer) -> Vec<GlobMatcher> {
    server.config_files.iter().filter_map(|pattern| glob(pattern)).collect()
}

fn start(shared: &Arc<Mutex<Shared>>, notifier: Notifier) -> notify::Result<RecommendedWatcher> {
    let (events, received) = mpsc::channel();
    let watcher = notify::recommended_watcher(move |event| {
        let _ = events.send(event);
    })?;
    let shared = Arc::clone(shared);
    thread::Builder::new()
        .name("lsp-watch".into())
        .spawn(move || listen(&received, &shared, &notifier))?;
    Ok(watcher)
}

/// Gathers changes until they quiet down, then routes them; ends with the watcher.
fn listen(received: &Receiver<notify::Result<Event>>, shared: &Mutex<Shared>, notifier: &Notifier) {
    while let Ok(first) = received.recv() {
        let mut changed = HashMap::new();
        gather(&mut changed, first);
        let delay = lock(shared).delay;
        let deadline = Instant::now() + delay * MAX_DELAYS;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match received.recv_timeout(delay.min(left)) {
                Ok(event) => gather(&mut changed, event),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if route(&mut lock(shared), changed) {
            notifier();
        }
    }
}

/// Notes the paths `event` changed, each with whether it was created.
fn gather(changed: &mut HashMap<PathBuf, bool>, event: notify::Result<Event>) {
    let Ok(event) = event else { return };
    if matches!(event.kind, EventKind::Access(_)) {
        return;
    }
    let created = matches!(event.kind, EventKind::Create(_));
    for path in event.paths {
        *changed.entry(path).or_default() |= created;
    }
}

/// Tells each server of the changed files it registered for, notes for a restart those
/// whose other changed files include a config file, and notes the servers not running at
/// a root where one of their config files is now; true when one is newly noted.
fn route(shared: &mut Shared, changed: HashMap<PathBuf, bool>) -> bool {
    let quiet = shared.restarts.is_empty() && shared.appeared.is_empty();
    let changed: Vec<_> = (changed.into_iter())
        .map(|(path, created)| {
            let kind = match (path.exists(), created) {
                (false, _) => (WatchKind::Delete, FileChangeType::DELETED),
                (true, true) => (WatchKind::Create, FileChangeType::CREATED),
                (true, false) => (WatchKind::Change, FileChangeType::CHANGED),
            };
            (path, kind)
        })
        .collect();
    for route in &shared.routes {
        let mut told = Vec::new();
        for (path, (kind, change)) in &changed {
            let Some(path) = route.place(path) else { continue };
            let told_of = lock(&route.registered).wants(&path, *kind);
            if told_of {
                told.push(FileEvent::new(uri::from_path(&path), *change));
            }
            // Config files are named from the root.
            let Ok(relative) = path.strip_prefix(&route.root) else { continue };
            if !told_of && route.config.iter().any(|glob| glob.is_match(relative)) {
                shared.restarts.insert((route.name, route.root.clone()), path.clone());
            }
            if *kind == WatchKind::Delete {
                continue;
            }
            let runs_here =
                |name| shared.routes.iter().any(|it| it.name == name && it.root == route.root);
            for (name, globs) in &shared.waiting {
                if globs.iter().any(|glob| glob.is_match(relative)) && !runs_here(*name) {
                    shared.appeared.insert((name, route.root.clone()));
                }
            }
        }
        if !told.is_empty() {
            send_reply(&route.replies, Outgoing::WatchedFiles { changes: told });
        }
    }
    quiet && !(shared.restarts.is_empty() && shared.appeared.is_empty())
}

#[cfg(test)]
mod tests {
    use notify::Watcher;
    use remacs_core::Buffer;
    use remacs_text::Text;
    use serde_json::json;

    use super::*;
    use crate::LspPlugin;

    fn temporary_root(test: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("remacs-watch-{test}-{}", std::process::id()));
        fs::create_dir_all(root.join("src")).unwrap();
        root
    }

    fn registered(root: &Path) -> Registered {
        let mut registered = Registered::default();
        registered.register(&json!({ "registrations": [
            { "id": "rs", "method": "workspace/didChangeWatchedFiles", "registerOptions": {
                "watchers": [{ "globPattern": format!("{}/**/*.rs", root.display()) }] } },
            { "id": "toml", "method": "workspace/didChangeWatchedFiles", "registerOptions": {
                "watchers": [{
                    "globPattern": { "baseUri": uri::from_path(root), "pattern": "**/Cargo.toml" },
                    "kind": 2,
                }] } },
            { "id": "other", "method": "textDocument/formatting" },
        ] }));
        registered
    }

    #[test]
    fn registered_globs_pick_files_and_changes() {
        let root = Path::new("/project");
        let mut registered = registered(root);
        let wants =
            |registered: &Registered, file: &str, kind| registered.wants(&root.join(file), kind);
        assert!(wants(&registered, "src/main.rs", WatchKind::Create));
        assert!(wants(&registered, "lib.rs", WatchKind::Delete));
        assert!(wants(&registered, "app/Cargo.toml", WatchKind::Change));
        assert!(!wants(&registered, "app/Cargo.toml", WatchKind::Delete), "only changes");
        assert!(!wants(&registered, "rust-analyzer.toml", WatchKind::Change));
        registered.unregister(&json!({ "unregisterations": [{ "id": "rs", "method": "" }] }));
        assert!(!wants(&registered, "src/main.rs", WatchKind::Change));
        assert!(wants(&registered, "Cargo.toml", WatchKind::Change));
    }

    fn bases(registered: &Registered) -> Vec<PathBuf> {
        registered.bases().map(Path::to_path_buf).collect()
    }

    #[test]
    fn registering_an_id_again_replaces_it_and_globs_name_their_directories() {
        let root = Path::new("/project");
        let mut registered = registered(root);
        assert_eq!(bases(&registered), [root, root]);
        let changes = registered.changes;
        registered.register(&json!({ "registrations": [
            { "id": "rs", "method": "workspace/didChangeWatchedFiles", "registerOptions": {
                "watchers": [
                    { "globPattern": "/shared/**/*.rs" },
                    { "globPattern": "/shared/src/*.{rs,md}" },
                    { "globPattern": "/home/Library/Application Support/rust-analyzer" },
                    { "globPattern": "**/*.md" },
                ] } },
        ] }));
        assert_eq!(registered.changes, changes + 1);
        assert!(!registered.wants(&root.join("src/main.rs"), WatchKind::Change));
        assert!(registered.wants(Path::new("/shared/src/lib.rs"), WatchKind::Change));
        let expected = [root, Path::new("/shared"), Path::new("/shared/src")];
        assert_eq!(bases(&registered), expected);
    }

    #[test]
    fn only_the_outermost_directories_are_watched() {
        let paths = |all: &[&str]| all.iter().map(PathBuf::from).collect::<Vec<_>>();
        let all = paths(&["/a/b", "/ab", "/a", "/a/b/c", "/c"]);
        assert_eq!(outermost(all), paths(&["/a", "/ab", "/c"]));
    }

    #[test]
    fn config_globs_take_alternatives_and_stay_in_their_directory() {
        let matches = |pattern, path| glob(pattern).unwrap().is_match(Path::new(path));
        let ruff = "{ruff,.ruff}.toml";
        assert!(matches(ruff, "ruff.toml") && matches(ruff, ".ruff.toml"));
        assert!(matches("**/go.{mod,work}", "go.mod") && matches("**/go.{mod,work}", "a/go.work"));
        assert!(!matches("tsconfig*.json", "packages/app/tsconfig.json"));
    }

    /// A route for `root` restarting on `rust-analyzer.toml`, and what it is told.
    fn route_for(root: &Path) -> (Route, Receiver<Outgoing>) {
        let (sender, told) = mpsc::channel();
        let route = Route {
            name: "rust-analyzer",
            root: root.to_path_buf(),
            canonical: fs::canonicalize(root).unwrap(),
            config: vec![glob("rust-analyzer.toml").unwrap(), glob("**/Cargo.toml").unwrap()],
            outside: Vec::new(),
            registered: Arc::new(Mutex::new(registered(root))),
            replies: Arc::new(Mutex::new(Some(sender))),
        };
        (route, told)
    }

    fn register_rust_files_in(registered: &SharedRegistered, directory: &Path) {
        lock(registered).register(&json!({ "registrations": [
            { "id": "outside", "method": "workspace/didChangeWatchedFiles", "registerOptions": {
                "watchers": [{ "globPattern": format!("{}/**/*.rs", directory.display()) }] } },
        ] }));
    }

    #[test]
    fn files_in_a_registered_directory_outside_the_root_are_told_of() {
        let root = temporary_root("outside-app");
        let dependency = temporary_root("outside-dependency");
        fs::write(dependency.join("src/lib.rs"), "").unwrap();
        fs::write(dependency.join("Cargo.toml"), "").unwrap();
        let (mut server, told) = route_for(&root);
        register_rust_files_in(&server.registered, &dependency);
        server.outside = vec![(dependency.clone(), canonical(&dependency))];
        let mut shared = Shared { routes: vec![server], ..Shared::default() };
        // As macOS reports them, under `/private`.
        let reported = canonical(&dependency);
        let changed = HashMap::from([
            (reported.join("src/lib.rs"), false),
            (reported.join("Cargo.toml"), false),
        ]);
        assert!(!route(&mut shared, changed), "config files count in the root only");
        let Ok(Outgoing::WatchedFiles { changes }) = told.try_recv() else {
            panic!("the server is told");
        };
        let lib = uri::from_path(&dependency.join("src/lib.rs"));
        assert_eq!(changes, [FileEvent::new(lib, FileChangeType::CHANGED)]);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&dependency).unwrap();
    }

    #[test]
    fn registered_files_are_told_of_and_other_config_files_restart() {
        let root = temporary_root("route");
        fs::write(root.join("src/main.rs"), "").unwrap();
        fs::write(root.join("rust-analyzer.toml"), "").unwrap();
        fs::write(root.join("Cargo.toml"), "").unwrap();
        let (server, told) = route_for(&root);
        let mut shared = Shared { routes: vec![server], ..Shared::default() };
        let changed = HashMap::from([
            (root.join("src/main.rs"), true),
            (root.join("gone.rs"), false),
            (root.join("Cargo.toml"), false),
            (root.join("README.md"), false),
            (PathBuf::from("/elsewhere/rust-analyzer.toml"), false),
        ]);
        assert!(!route(&mut shared, changed), "nothing to restart");
        let Ok(Outgoing::WatchedFiles { mut changes }) = told.try_recv() else {
            panic!("the server is told");
        };
        changes.sort_by_key(|event| event.uri.to_string());
        let event = |file: &str, change| FileEvent::new(uri::from_path(&root.join(file)), change);
        let expected = [
            event("Cargo.toml", FileChangeType::CHANGED),
            event("gone.rs", FileChangeType::DELETED),
            event("src/main.rs", FileChangeType::CREATED),
        ];
        assert_eq!(changes, expected);

        // Cargo.toml was registered for changes only.
        fs::remove_file(root.join("Cargo.toml")).unwrap();
        let changed = HashMap::from([
            (root.join("rust-analyzer.toml"), false),
            (root.join("Cargo.toml"), false),
        ]);
        assert!(route(&mut shared, changed));
        let restarted = shared.restarts.keys().cloned().collect::<Vec<_>>();
        assert_eq!(restarted, [("rust-analyzer", root.clone())]);
        assert!(told.try_recv().is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn config_files_appearing_where_their_server_is_not_running_are_noted() {
        let root = temporary_root("appear");
        fs::write(root.join("tailwind.config.js"), "").unwrap();
        fs::write(root.join("rust-analyzer.toml"), "").unwrap();
        let (server, _told) = route_for(&root);
        let waiting = |name, pattern| (name, vec![glob(pattern).unwrap()]);
        let mut shared = Shared {
            routes: vec![server],
            waiting: vec![
                waiting("tailwindcss", "tailwind.config.*"),
                waiting("rust-analyzer", "rust-analyzer.toml"),
                waiting("eslint", "eslint.config.*"),
            ],
            ..Shared::default()
        };
        let changed = HashMap::from([
            (root.join("tailwind.config.js"), true),
            (root.join("rust-analyzer.toml"), false),
            (root.join("eslint.config.js"), false),
            (PathBuf::from("/elsewhere/tailwind.config.js"), true),
        ]);
        assert!(route(&mut shared, changed));
        assert_eq!(shared.appeared, HashSet::from([("tailwindcss", root.clone())]));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_changed_config_file_on_disk_wakes_the_editor_to_restart() {
        let root = temporary_root("disk");
        let (sender, notified) = mpsc::channel();
        let notifier: Notifier = Arc::new(move || {
            let _ = sender.send(());
        });
        let (server, _told) = route_for(&root);
        let shared = Arc::new(Mutex::new(Shared { routes: vec![server], ..Shared::default() }));
        let mut watcher = start(&shared, notifier).unwrap();
        watcher.watch(&root, RecursiveMode::Recursive).unwrap();
        fs::write(root.join("rust-analyzer.toml"), "[check]\n").unwrap();
        notified.recv_timeout(Duration::from_secs(5)).unwrap();
        let restarts = mem::take(&mut lock(&shared).restarts);
        assert_eq!(restarts.into_keys().collect::<Vec<_>>(), [("rust-analyzer", root.clone())]);
        fs::remove_dir_all(&root).unwrap();
    }

    static PLUGIN: LspPlugin = LspPlugin::new(
        "[[servers]]\n\
         name = \"waiting\"\n\
         command = \"sh\"\n\
         args = [\"-c\", \"cat > /dev/null\"]\n\
         languages = { Fundamental = \"plaintext\" }\n\
         config-files = [\"waiting.toml\"]\n",
    );

    /// An editor with `plugin`, on a file in a new project root, and its wake-ups.
    fn editor_on(plugin: &'static LspPlugin, test: &str) -> (Editor, Receiver<()>, PathBuf) {
        let (sender, notified) = mpsc::channel();
        let mut editor = Editor::new(&[plugin]);
        editor.set_notifier(Arc::new(move || {
            let _ = sender.send(());
        }));
        let root = temporary_root(test);
        let file = root.join("notes.txt");
        editor.add_buffer(Buffer::new("notes.txt", Text::default(), "Fundamental").with_file(file));
        editor.refresh();
        (editor, notified, root)
    }

    fn refresh_until(
        editor: &mut Editor,
        notified: &Receiver<()>,
        done: impl Fn(&mut Editor) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done(editor) {
            notified.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap();
            editor.refresh();
        }
    }

    #[test]
    fn a_server_restarts_for_its_project_when_its_config_file_changes() {
        let (mut editor, notified, root) = editor_on(&PLUGIN, "restart");
        let running = |editor: &mut Editor| {
            let clients = editor.plugin_state::<Clients>();
            clients.running().map(|(_, client)| Rc::downgrade(client)).next().unwrap()
        };
        let first = running(&mut editor);
        fs::write(root.join("waiting.toml"), "").unwrap();
        refresh_until(&mut editor, &notified, |editor| {
            editor.echo().as_deref() == Some("Restarted waiting: waiting.toml changed")
        });
        editor.refresh();
        assert!(first.upgrade().is_none(), "the old server is gone");
        assert!(running(&mut editor).upgrade().is_some(), "a new one runs");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_directory_outside_the_root_is_watched_once_registered() {
        let (mut editor, _notified, root) = editor_on(&PLUGIN, "outside-watch");
        let dependency = temporary_root("outside-watched");
        let watched = |editor: &mut Editor| editor.plugin_state::<ProjectWatch>().watched.clone();
        let before = watched(&mut editor);
        assert_eq!(before.len(), 1);
        let clients = editor.plugin_state::<Clients>();
        let (registered, _) = clients.running().next().unwrap().1.listener();
        register_rust_files_in(&registered, &dependency);
        editor.refresh();
        let expected: HashSet<_> = before.into_iter().chain([dependency.clone()]).collect();
        assert_eq!(watched(&mut editor), expected);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&dependency).unwrap();
    }

    static DECLINING: LspPlugin = LspPlugin::new(
        "[[servers]]\n\
         name = \"running\"\n\
         command = \"sh\"\n\
         args = [\"-c\", \"cat > /dev/null\"]\n\
         languages = { Fundamental = \"plaintext\" }\n\
         [[servers]]\n\
         name = \"waiting\"\n\
         command = \"sh\"\n\
         args = [\"-c\", \"cat > /dev/null\"]\n\
         languages = { Fundamental = \"plaintext\" }\n\
         when = { files = [\"waiting.toml\"] }\n\
         config-files = [\"waiting.toml\"]\n",
    );

    #[test]
    fn a_declined_server_starts_once_its_config_file_appears() {
        let (mut editor, notified, root) = editor_on(&DECLINING, "appear-start");
        let started = |editor: &mut Editor| {
            let clients = editor.plugin_state::<Clients>();
            clients.running_servers().map(|(name, _, _)| name).collect::<HashSet<_>>()
        };
        assert_eq!(started(&mut editor), HashSet::from(["running"]));
        fs::write(root.join("waiting.toml"), "").unwrap();
        refresh_until(&mut editor, &notified, |editor| started(editor).contains("waiting"));
        assert_eq!(started(&mut editor), HashSet::from(["running", "waiting"]));
        fs::remove_dir_all(&root).unwrap();
    }
}
