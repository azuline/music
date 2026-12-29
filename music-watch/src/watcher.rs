//! The watcher module is architected to decouple the event listener from the event processor.
//!
//! This is because we must introduce a wait into the event processor, but we do not want to block
//! the event listener. The listener is the thread of the `notify` library, which sends the events
//! over a channel. The processor is the thread that called `start_watchdog`, which keeps the
//! events that are waiting in a queue.
//!
//! Why do we need to introduce a wait time into the event processor? Changes to releases occur
//! across an entire directory, but change events come in one file at a time. If we respond to a
//! file event too early, we may do silly things like write a new `.rose.{uuid}.toml` file, only to
//! have a pre-existing one suddenly appear after. We only want to operate on a release once all
//! files have finished changing.

use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use log::{debug, error, info};
use music_core::cache::{
    CacheError, update_cache_evict_nonexistent_collages, update_cache_evict_nonexistent_playlists,
    update_cache_evict_nonexistent_releases, update_cache_for_collages, update_cache_for_playlists,
    update_cache_for_releases, write_lock,
};
use music_core::config::Config;
use notify::event::{EventKind, ModifyKind, RenameMode};
use notify::{RecursiveMode, Watcher};

/// How long a release waits after an event before it is processed.
const RELEASE_WAIT: Duration = Duration::from_secs(2);
/// An event that repeats an event from less than this long ago is dropped.
const DEBOUNCE: Duration = Duration::from_millis(200);

/// Shorten wait times if we are in a test. This way a test runs faster. This is wasteful in
/// production though.
fn wait_divider() -> u32 {
    if std::env::var_os("MUSIC_IN_TEST").is_some_and(|x| !x.is_empty()) {
        10
    } else {
        1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventType {
    Created,
    Deleted,
    Modified,
    Moved,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WatchdogEvent {
    Collage(EventType, String),
    Playlist(EventType, String),
    Release(EventType, PathBuf),
}

/// The events of the watcher that a filesystem event stands for. A move is reported with the path
/// that the file was moved to.
fn classify(kind: &EventKind, paths: &[PathBuf]) -> Vec<(EventType, PathBuf)> {
    let etype = match kind {
        EventKind::Create(_) => EventType::Created,
        EventKind::Remove(_) => EventType::Deleted,
        // A file that was moved away is gone, and a file that was moved here is new.
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => EventType::Deleted,
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => EventType::Created,
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
            return paths
                .last()
                .map(|p| (EventType::Moved, p.clone()))
                .into_iter()
                .collect();
        }
        // The other backends do not tell which side of the move a path is, so the path may be
        // either. Processing it as moved both updates and evicts.
        EventKind::Modify(ModifyKind::Name(_)) => EventType::Moved,
        EventKind::Modify(_) => EventType::Modified,
        EventKind::Access(_) | EventKind::Any | EventKind::Other => return vec![],
    };
    paths.iter().map(|p| (etype, p.clone())).collect()
}

/// Convert an event on a path to an event on the collage, playlist, or release that the path is
/// of. `source_dirs` are the names of the source directory: the configured one first, and then the
/// one that the operating system reports, which has the symlinks resolved.
fn make_event(source_dirs: &[PathBuf], etype: EventType, path: &Path) -> Option<WatchdogEvent> {
    let relative_path = source_dirs.iter().find_map(|dir| path.strip_prefix(dir).ok())?;
    let mut components = relative_path.components();
    let Some(Component::Normal(first)) = components.next() else {
        return None;
    };

    // Collage and playlist events.
    for (dir, is_collage) in [("!collages", true), ("!playlists", false)] {
        if first != dir {
            continue;
        }
        let rest = components.as_path();
        if rest.as_os_str().is_empty() {
            break;
        }
        let name = rest.to_str()?.strip_suffix(".toml")?.to_owned();
        return Some(if is_collage {
            WatchdogEvent::Collage(etype, name)
        } else {
            WatchdogEvent::Playlist(etype, name)
        });
    }

    // Release event.
    Some(WatchdogEvent::Release(etype, source_dirs.first()?.join(first)))
}

/// The events for the files of a collage or playlist directory that has just appeared. The files
/// written before the operating system began to watch the new directory were never reported.
fn events_in_new_directory(source_dirs: &[PathBuf], etype: EventType, path: &Path) -> Vec<WatchdogEvent> {
    if !matches!(etype, EventType::Created | EventType::Moved) {
        return vec![];
    }
    let is_special_dir = source_dirs
        .iter()
        .any(|dir| path == dir.join("!collages") || path == dir.join("!playlists"));
    if !is_special_dir {
        return vec![];
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return vec![];
    };
    entries
        .filter_map(|entry| make_event(source_dirs, EventType::Created, &entry.ok()?.path()))
        .collect()
}

fn handle_event(c: &Config, e: &WatchdogEvent) -> Result<(), CacheError> {
    debug!("Handling watcher event {e:?}");
    // The updates of an event are one workload: they wait for the writer that caused the event.
    let _lock = write_lock(c)?;
    match e {
        WatchdogEvent::Collage(EventType::Created | EventType::Modified, collage) => {
            update_cache_for_collages(c, Some(std::slice::from_ref(collage)), false)
        }
        // Another collage/playlist file may have the same name in a different Unicode form. If so,
        // it takes over the name, so update before evicting.
        WatchdogEvent::Collage(EventType::Deleted | EventType::Moved, collage) => {
            update_cache_for_collages(c, Some(std::slice::from_ref(collage)), false)?;
            update_cache_evict_nonexistent_collages(c)
        }
        WatchdogEvent::Playlist(EventType::Created | EventType::Modified, playlist) => {
            update_cache_for_playlists(c, Some(std::slice::from_ref(playlist)), false)
        }
        WatchdogEvent::Playlist(EventType::Deleted | EventType::Moved, playlist) => {
            update_cache_for_playlists(c, Some(std::slice::from_ref(playlist)), false)?;
            update_cache_evict_nonexistent_playlists(c)
        }
        WatchdogEvent::Release(EventType::Created | EventType::Modified, release) => {
            update_cache_for_releases(c, Some(std::slice::from_ref(release)), false, false)
        }
        // A deleted file leaves its release behind, which no longer has that track.
        WatchdogEvent::Release(EventType::Deleted, release) => {
            if release.is_dir() {
                update_cache_for_releases(c, Some(std::slice::from_ref(release)), false, false)?;
            }
            update_cache_evict_nonexistent_releases(c)
        }
        WatchdogEvent::Release(EventType::Moved, release) => {
            update_cache_for_releases(c, Some(std::slice::from_ref(release)), false, false)?;
            update_cache_evict_nonexistent_releases(c)
        }
    }
}

fn handle_event_logged(c: &Config, e: &WatchdogEvent) {
    if let Err(err) = handle_event(c, e) {
        error!("Failed to update the read cache for watcher event {e:?}: {err}");
    }
}

/// Process the events of the listener forever.
fn event_processor(c: &Config, source_dirs: &[PathBuf], queue: &mpsc::Receiver<notify::Result<notify::Event>>) {
    let release_wait = RELEASE_WAIT / wait_divider();
    let mut debounce_times: HashMap<WatchdogEvent, Instant> = HashMap::new();
    // The release events that are waiting, with the time that they are due. They are in the order
    // that they are due in, as each waits for the same duration.
    let mut waiting: VecDeque<(Instant, WatchdogEvent)> = VecDeque::new();
    loop {
        while let Some((due, _)) = waiting.front()
            && *due <= Instant::now()
            && let Some((_, event)) = waiting.pop_front()
        {
            handle_event_logged(c, &event);
        }

        let received = match waiting.front() {
            Some((due, _)) => queue.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => queue.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let event = match received {
            Ok(Ok(event)) => event,
            Ok(Err(e)) => {
                error!("Failed to watch the source directory: {e}");
                continue;
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };

        let mut pending = vec![];
        for (etype, path) in classify(&event.kind, &event.paths) {
            debug!("Notified of {etype:?} event for {}", path.display());
            let mut events = events_in_new_directory(source_dirs, etype, &path);
            events.extend(make_event(source_dirs, etype, &path));
            pending.extend(events);
        }

        for event in pending.drain(..) {
            // Debounce events.
            let now = Instant::now();
            if debounce_times
                .get(&event)
                .is_some_and(|last| now.duration_since(*last) < DEBOUNCE)
            {
                continue;
            }
            debounce_times.insert(event.clone(), now);

            match event {
                // Insert a delay before processing the release, without blocking the other events.
                WatchdogEvent::Release(..) => waiting.push_back((now + release_wait, event)),
                WatchdogEvent::Collage(..) | WatchdogEvent::Playlist(..) => handle_event_logged(c, &event),
            }
        }
    }
}

/// Watch the source directory and update the read cache as it changes, forever. `ready` is called
/// once the listener is watching: a caller that changes files can wait on it, so that it does not
/// race an observer that isn't listening yet.
pub fn start_watchdog(c: &Config, ready: Option<Box<dyn FnOnce()>>) -> notify::Result<()> {
    let (tx, rx) = mpsc::channel();
    info!("Starting watchdog filesystem event listener");
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(&c.music_source_dir, RecursiveMode::Recursive)?;
    let mut source_dirs = vec![c.music_source_dir.clone()];
    if let Ok(resolved) = c.music_source_dir.canonicalize()
        && resolved != c.music_source_dir
    {
        source_dirs.push(resolved);
    }
    if let Some(ready) = ready {
        ready();
    }
    info!("Starting watchdog event processor");
    event_processor(c, &source_dirs, &rx);
    Ok(())
}

#[cfg(test)]
mod tests {
    use notify::event::{CreateKind, DataChange, RemoveKind};

    use super::*;

    fn events(kind: EventKind, paths: &[&str]) -> Vec<WatchdogEvent> {
        // The operating system reports the paths under the second name.
        let source_dirs = [PathBuf::from("/music"), PathBuf::from("/private/music")];
        let paths: Vec<PathBuf> = paths.iter().map(|p| source_dirs[1].join(p)).collect();
        classify(&kind, &paths)
            .into_iter()
            .filter_map(|(etype, path)| make_event(&source_dirs, etype, &path))
            .collect()
    }

    #[test]
    fn test_events_of_filesystem_events() {
        let release = |etype, name: &str| WatchdogEvent::Release(etype, Path::new("/music").join(name));

        // Any path inside of a release is an event on the release directory.
        assert_eq!(
            events(EventKind::Create(CreateKind::File), &["Release/CD1/01.flac"]),
            vec![release(EventType::Created, "Release")]
        );
        assert_eq!(
            events(EventKind::Modify(ModifyKind::Data(DataChange::Any)), &["Release"]),
            vec![release(EventType::Modified, "Release")]
        );
        assert_eq!(
            events(EventKind::Remove(RemoveKind::Folder), &["Release"]),
            vec![release(EventType::Deleted, "Release")]
        );
        // A move is an event on the destination.
        assert_eq!(
            events(EventKind::Modify(ModifyKind::Name(RenameMode::Both)), &["Old", "New"]),
            vec![release(EventType::Moved, "New")]
        );
        assert_eq!(
            events(EventKind::Modify(ModifyKind::Name(RenameMode::From)), &["Old"]),
            vec![release(EventType::Deleted, "Old")]
        );
        assert_eq!(
            events(EventKind::Modify(ModifyKind::Name(RenameMode::To)), &["New"]),
            vec![release(EventType::Created, "New")]
        );

        // Collages and playlists are named after their TOML files.
        assert_eq!(
            events(EventKind::Create(CreateKind::File), &["!collages/Rose Gold.toml"]),
            vec![WatchdogEvent::Collage(EventType::Created, "Rose Gold".to_owned())]
        );
        assert_eq!(
            events(EventKind::Remove(RemoveKind::File), &["!playlists/Lala Lisa.toml"]),
            vec![WatchdogEvent::Playlist(EventType::Deleted, "Lala Lisa".to_owned())]
        );
        // And their other files, such as playlist cover arts and locks, are not events.
        assert_eq!(
            events(EventKind::Create(CreateKind::File), &["!playlists/Lala Lisa.jpg"]),
            vec![]
        );

        // Reads, the source directory itself, and paths outside of it are not events.
        assert_eq!(
            events(EventKind::Access(notify::event::AccessKind::Any), &["Release"]),
            vec![]
        );
        assert_eq!(events(EventKind::Create(CreateKind::Folder), &[""]), vec![]);
        assert_eq!(
            events(EventKind::Create(CreateKind::Folder), &["/elsewhere/Release"]),
            vec![]
        );
    }
}
