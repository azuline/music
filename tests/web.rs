//! Tests of the web app, which run its server over a real library and talk to it over HTTP, as a
//! browser does.
#![cfg(feature = "web")]

mod common;

use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::sync::mpsc;

use common::{TIMEOUT, music};
use music::audiotags::AudioTags;
use music::cache::{
    get_collage_releases, get_playlist, get_playlist_tracks, get_release, list_collages, update_cache, write_lock,
};
use music::releases::set_release_favorite;
use music::testing::{TestLibrary, retry_for, testdata};
use serde_json::{Value, json};

/// The web app of a library, served by a daemon until this is dropped.
struct WebApp<'a> {
    library: &'a TestLibrary,
    host: String,
    agent: ureq::Agent,
}

struct Reply {
    status: u16,
    headers: ureq::http::HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&self.body)))
    }

    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", |value| value.to_str().unwrap())
    }
}

/// Serve the web app of a library on a free port. `web` is TOML for the `[web]` table of the
/// configuration.
fn serve<'a>(library: &'a mut TestLibrary, web: &str) -> WebApp<'a> {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    library.configure("", &format!("\n[web]\nport = {port}\n{web}"));
    music(library, &["web", "serve"]).run_daemon();
    let app = WebApp {
        library,
        host: format!("127.0.0.1:{port}"),
        agent: ureq::Agent::config_builder().http_status_as_error(false).build().into(),
    };
    let started = retry_for(TIMEOUT, || {
        app.agent
            .get(format!("http://{}/api/manifest", app.host))
            .call()
            .is_ok()
    });
    assert!(started, "timed out waiting for the web app to start");
    app
}

impl Drop for WebApp<'_> {
    fn drop(&mut self) {
        // The test may have stopped the web app itself.
        let _ = std::process::Command::new(env!("CARGO_BIN_EXE_music"))
            .arg("--config")
            .arg(&self.library.config_path)
            .args(["web", "stop"])
            .output();
    }
}

impl WebApp<'_> {
    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.host)
    }

    fn reply(response: ureq::http::Response<ureq::Body>) -> Reply {
        let (parts, mut body) = response.into_parts();
        Reply {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: body.read_to_vec().unwrap(),
        }
    }

    fn get(&self, path: &str) -> Reply {
        Self::reply(self.agent.get(self.url(path)).call().unwrap())
    }

    fn get_range(&self, path: &str, range: &str) -> Reply {
        Self::reply(self.agent.get(self.url(path)).header("Range", range).call().unwrap())
    }

    /// Send a request with a body from an origin. The app's own pages send the origin that they were
    /// loaded from, which `origin` returns.
    fn send(&self, method: &str, path: &str, origin: Option<&str>, content_type: &str, body: &[u8]) -> Reply {
        let mut request = ureq::http::Request::builder()
            .method(method)
            .uri(self.url(path))
            .header("Content-Type", content_type);
        if let Some(origin) = origin {
            request = request.header("Origin", origin);
        }
        Self::reply(self.agent.run(request.body(body).unwrap()).unwrap())
    }

    fn origin(&self) -> String {
        format!("http://{}", self.host)
    }

    fn post(&self, path: &str, body: &Value) -> Reply {
        let body = body.to_string();
        self.send("POST", path, Some(&self.origin()), "application/json", body.as_bytes())
    }

    fn put(&self, path: &str, content_type: &str, body: &[u8]) -> Reply {
        self.send("PUT", path, Some(&self.origin()), content_type, body)
    }

    fn delete(&self, path: &str) -> Reply {
        self.send("DELETE", path, Some(&self.origin()), "", b"")
    }

    /// Make a write, and return the JSON of the answer.
    fn mutate(&self, mutation: Value) -> Value {
        let reply = self.post("/api/mutations", &mutation);
        assert_eq!(
            reply.status,
            200,
            "{mutation}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        reply.json()
    }

    /// Make a write that the server refuses, and return the reason.
    fn mutate_refused(&self, mutation: Value) -> String {
        let reply = self.post("/api/mutations", &mutation);
        assert_eq!(
            reply.status,
            422,
            "{mutation}: {}",
            String::from_utf8_lossy(&reply.body)
        );
        reply.json()["error"].as_str().unwrap().to_owned()
    }

    /// The data of each unit of a kind in the snapshot, in the order of their IDs.
    fn units(&self, kind: &str) -> Vec<Value> {
        let snapshot = self.get("/api/snapshot").json();
        let units = snapshot["units"].as_array().unwrap();
        units
            .iter()
            .filter(|unit| unit["kind"] == kind)
            .map(|unit| unit["data"].clone())
            .collect()
    }

    /// Wait for the cover art of a unit to have another version than `previous`, and return it.
    /// The version is null when the unit has no cover art.
    fn next_cover_version(&self, kind: &str, id: &str, previous: &Value) -> Value {
        let mut version = previous.clone();
        let changed = retry_for(TIMEOUT, || {
            version = self.unit(kind, id)["data"]["cover"].clone();
            version != *previous
        });
        assert!(changed, "timed out waiting for the cover art of {kind} {id} to change");
        version
    }

    /// Check what a browser gets from the URL of a cover art: the image, and for how long it may
    /// keep it.
    #[track_caller]
    fn assert_cover(&self, url: &str, image: &[u8], cache_control: &str) {
        let reply = self.get(url);
        assert_eq!(
            (
                reply.status,
                reply.header("content-type"),
                reply.header("cache-control")
            ),
            (200, "image/jpeg", cache_control),
            "{url}"
        );
        assert!(reply.body == image, "{url} is another image");
    }

    fn unit(&self, kind: &str, id: &str) -> Value {
        let reply = self.post("/api/units", &json!({"units": [{"kind": kind, "id": id}]}));
        reply.json()["units"][0].clone()
    }
}

/// A JPEG of one color, whose sides are of `size` pixels.
fn jpeg(size: u32, color: [u8; 3]) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(size, size, image::Rgb(color));
    let mut encoded = vec![];
    image::codecs::jpeg::JpegEncoder::new(&mut encoded)
        .encode_image(&image)
        .unwrap();
    encoded
}

const IMMUTABLE: &str = "public, max-age=31536000, immutable";

fn names(units: &[Value], key: &str) -> Vec<String> {
    units
        .iter()
        .map(|unit| unit[key].as_str().unwrap().to_owned())
        .collect()
}

/// The data of the unit of a kind and ID in the answer to a write.
fn changed<'a>(answer: &'a Value, kind: &str, id: &str) -> &'a Value {
    answer["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|unit| unit["kind"] == kind && unit["id"] == id)
        .map(|unit| &unit["data"])
        .unwrap_or_else(|| panic!("the write did not change {kind} {id}: {answer}"))
}

#[test]
fn test_web_sync() {
    let mut library = TestLibrary::new();
    let app = serve(
        &mut library,
        "[[web.views]]\nname = \"Everything\"\nentity = \"release\"\n\
         [[web.views]]\nname = \"K-Pop Artists\"\nentity = \"artist\"\nmatcher = \"genre:^K-Pop$\"\n",
    );
    let c = &app.library.config;
    let release_1 = app.library.release_id("Test Release 1");
    let release_2 = app.library.release_id("Test Release 2");

    // The snapshot is the whole library: every release, track, collage, playlist, and view, and the
    // settings of the interface.
    let snapshot = app.get("/api/snapshot");
    assert_eq!(snapshot.status, 200);
    let releases = app.units("release");
    let mut titles = names(&releases, "title");
    titles.sort();
    assert_eq!(titles, ["I Love Blackpink", "I Love Carly", "I Love NewJeans"]);
    assert_eq!(releases.len(), 3);
    assert_eq!(app.units("track").len(), 6);
    assert_eq!(names(&app.units("collage"), "name"), ["Rose Gold"]);
    assert_eq!(names(&app.units("playlist"), "name"), ["Lala Lisa"]);
    // The browser application is written against these shapes (`web/src/types.ts`).
    assert_eq!(
        app.unit("release", "ilovecarly")["data"],
        json!({
            "id": "ilovecarly",
            "title": "I Love Carly",
            "type": "album",
            "releasedate": "1990-02-05",
            "originaldate": null,
            "compositiondate": null,
            "recordingdate": null,
            "edition": null,
            "catalognumber": null,
            "media": null,
            "new": false,
            "favorite": false,
            "rating": null,
            "disctotal": 1,
            "genres": ["Pop", "Dream Pop"],
            "parent_genres": ["Alternative Rock", "Neo-Psychedelia", "Psychedelia", "Rock"],
            "secondary_genres": [],
            "parent_secondary_genres": [],
            "descriptors": [],
            "labels": ["A Cool Label"],
            "artists": {"main": [{"name": "Carly Rae Jepsen", "alias": false}]},
            "added_at": "2023-10-23 00:00:00-04:00",
            "cover": null,
        })
    );
    assert_eq!(
        app.unit("track", "iloveloona")["data"],
        json!({
            "id": "iloveloona",
            "release": "ilovecarly",
            "title": "Track 1",
            "tracknumber": "1",
            "tracktotal": 2,
            "discnumber": "1",
            "duration": 2,
            "artists": {"main": [{"name": "Carly Rae Jepsen", "alias": false}]},
        })
    );
    // A view with a matcher lists what it shows, and a view without one shows everything.
    let kpop: Vec<String> = releases
        .iter()
        .filter(|release| release["genres"].as_array().unwrap().contains(&json!("K-Pop")))
        .map(|release| release["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(!kpop.is_empty() && kpop.len() < 3);
    let mut views = app.units("view");
    views.sort_by_key(|view| view["position"].as_u64());
    let mut listed: Vec<String> = views[1]["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_owned())
        .collect();
    listed.sort();
    let mut kpop_sorted = kpop.clone();
    kpop_sorted.sort();
    assert_eq!(listed, kpop_sorted);
    views[1]["releases"] = Value::Null;
    assert_eq!(
        views,
        [
            json!({"name": "Everything", "entity": "release", "position": 0, "releases": null, "tracks": null}),
            json!({"name": "K-Pop Artists", "entity": "artist", "position": 1, "releases": null, "tracks": null}),
        ]
    );
    assert_eq!(
        app.units("ui"),
        [json!({"sidebar_width": null, "detail_width": null, "detail_split": null, "tables": {}})]
    );

    // The cover arts are not in the snapshot: a unit only has the version of its cover art.
    let playlist = &app.units("playlist")[0];
    assert_eq!(playlist["cover"].as_str().unwrap().len(), 16);
    assert!(snapshot.body.len() < 20_000);

    // The manifest has the hash of each unit of the snapshot.
    let manifest = app.get("/api/manifest").json();
    let snapshot = snapshot.json();
    for unit in snapshot["units"].as_array().unwrap() {
        let (kind, id) = (unit["kind"].as_str().unwrap(), unit["id"].as_str().unwrap());
        assert_eq!(manifest["units"][kind][id], unit["hash"]);
    }
    assert_eq!(
        manifest["units"]
            .as_object()
            .unwrap()
            .values()
            .map(|units| units.as_object().unwrap().len())
            .sum::<usize>(),
        snapshot["units"].as_array().unwrap().len()
    );

    // A browser listens for the changes. The stream opens with the generation of the library.
    let events = app.agent.get(app.url("/api/events")).call().unwrap();
    let (event_tx, event_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (_, body) = events.into_parts();
        for line in BufReader::new(body.into_reader()).lines() {
            let Ok(line) = line else { return };
            if event_tx.send(line).is_err() {
                return;
            }
        }
    });
    assert_eq!(event_rx.recv_timeout(TIMEOUT).unwrap(), "event: hello");

    // Another process writes to the library: here, this one. The manifest and the units follow,
    // and the listening browser is told which unit changed.
    let hash_before = manifest["units"]["release"][&release_1].clone();
    assert_eq!(app.unit("release", &release_1)["data"]["favorite"], false);
    set_release_favorite(c, &release_1, true).unwrap();
    let followed = retry_for(TIMEOUT, || {
        app.get("/api/manifest").json()["units"]["release"][&release_1] != hash_before
    });
    assert!(followed, "timed out waiting for the manifest to change");
    let unit = app.unit("release", &release_1);
    assert_eq!(unit["data"]["favorite"], true);
    assert_eq!(
        app.get("/api/manifest").json()["units"]["release"][&release_1],
        unit["hash"]
    );
    let hint = json!({"kind": "release", "id": release_1, "hash": unit["hash"]});
    let hinted = retry_for(TIMEOUT, || {
        event_rx.try_iter().any(|line| {
            line.strip_prefix("data: ")
                .and_then(|data| serde_json::from_str(data).ok())
                == Some(hint.clone())
        })
    });
    assert!(hinted, "timed out waiting for the event of the change");

    // A unit that does not exist is reported as deleted, and so is one of a kind that only another
    // version of the app has.
    let missing = json!([{"kind": "release", "id": "nope"}, {"kind": "nope", "id": "Rose Gold"}]);
    let request = json!({"units": [missing[0], missing[1], {"kind": "collage", "id": "Rose Gold"}]});
    let reply = app.post("/api/units", &request).json();
    assert_eq!(reply["deleted"], missing);
    assert_eq!(reply["units"][0]["data"]["name"], "Rose Gold");

    // The audio of a track is streamed from its file, in the ranges that the player asks for.
    let track = app
        .units("track")
        .into_iter()
        .find(|track| track["release"] == release_2)
        .unwrap();
    let track_id = track["id"].as_str().unwrap();
    let path = app.library.source_dir().join("Test Release 2");
    let file = fs::read_dir(&path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| AudioTags::from_file(path).is_ok_and(|tags| tags.id.as_deref() == Some(track_id)))
        .unwrap();
    let audio = fs::read(file).unwrap();
    let whole = app.get(&format!("/api/tracks/{track_id}/audio"));
    assert_eq!((whole.status, whole.header("accept-ranges")), (200, "bytes"));
    assert!(whole.body == audio);
    let part = app.get_range(&format!("/api/tracks/{track_id}/audio"), "bytes=100-199");
    assert_eq!(part.status, 206);
    assert_eq!(part.header("content-range"), format!("bytes 100-199/{}", audio.len()));
    assert!(part.body == audio[100..200]);
    // Files are only served by the ID of their track.
    assert_eq!(app.get("/api/tracks/nope/audio").status, 404);
    assert_eq!(app.get("/api/tracks/..%2F..%2Fconfig.toml/audio").status, 404);

    // Every other path is the app, which browsers may not frame or load other sites' code into.
    for path in ["/", "/releases/anything"] {
        let page = app.get(path);
        assert_eq!(
            (page.status, page.header("content-type")),
            (200, "text/html; charset=utf-8")
        );
        assert_eq!(
            page.header("content-security-policy"),
            "default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'"
        );
        assert_eq!(page.header("x-content-type-options"), "nosniff");
        assert_eq!(page.header("x-frame-options"), "DENY");
        assert_eq!(page.header("access-control-allow-origin"), "");
    }
    assert_eq!(app.get("/api/nope").status, 404);

    // The read cache is disposable: the app follows the one that replaces it.
    for file in common::entries_with(&c.cache_dir, "cache.sqlite3") {
        fs::remove_file(file).unwrap();
    }
    music(app.library, &["cache", "update"]).run();
    set_release_favorite(c, &release_1, false).unwrap();
    let followed = retry_for(TIMEOUT, || {
        app.unit("release", &release_1)["data"]["favorite"] == false && app.units("track").len() == 6
    });
    assert!(followed, "timed out waiting for the app to read the new cache");
}

#[test]
fn test_web_views_loose_tracks() {
    let mut library = TestLibrary::new();
    for mut tags in library.tags("Test Release 2") {
        tags.releasetype = "loosetrack".to_owned();
        tags.flush(false, true).unwrap();
    }
    update_cache(&library.config, false, false).unwrap();
    let app = serve(
        &mut library,
        "[[web.views]]\nname = \"Pop\"\nentity = \"release\"\nmatcher = \"genre:Pop\"\n\
         [[web.views]]\nname = \"Loose\"\nentity = \"release\"\nmatcher = \"releasetype:^loosetrack$\"\n\
         [[web.views]]\nname = \"Collage\"\nentity = \"release\"\nmatcher = \"'collage:^Rose Gold$'\"\n",
    );
    let loose = app.library.release_id("Test Release 2");
    let shown = |view: &str| {
        app.unit("view", view)["data"]["releases"]
            .as_array()
            .unwrap()
            .contains(&json!(loose))
    };

    // As in the virtual filesystem, a loose track is only shown by the views that select it: by its
    // type, or by a collage that it is in.
    assert!(!shown("Pop"));
    assert!(shown("Loose"));
    assert!(shown("Collage"));
}

#[test]
fn test_web_writes() {
    let mut library = TestLibrary::new();
    let app = serve(&mut library, "");
    let c = &app.library.config;
    let release_1 = app.library.release_id("Test Release 1");
    let release_2 = app.library.release_id("Test Release 2");
    let track = app.library.track_ids()[0].1.clone();
    let rating = json!({"op": "set_release_rating", "id": release_1, "value": 4});

    // A write must come from the app itself: another site's page sends its own origin, and a
    // browser always sends one.
    let body = rating.to_string();
    for origin in [None, Some("http://evil.example"), Some("http://127.0.0.1:1")] {
        let reply = app.send("POST", "/api/mutations", origin, "application/json", body.as_bytes());
        assert_eq!(reply.status, 403, "origin {origin:?}");
    }
    assert_eq!(get_release(c, &release_1).unwrap().unwrap().rating, None);

    // A write answers with the units that it changed. It is made to the source files.
    let answer = app.mutate(rating.clone());
    assert_eq!(changed(&answer, "release", &release_1)["rating"], 4);
    assert_eq!(get_release(c, &release_1).unwrap().unwrap().rating, Some(4));
    let datafile = fs::read_to_string(
        app.library
            .source_dir()
            .join("Test Release 1")
            .join(format!(".rose.{release_1}.toml")),
    )
    .unwrap();
    assert!(datafile.contains("rating = 4"), "{datafile}");
    // A write that is sent again changes nothing.
    let answer = app.mutate(rating.clone());
    assert_eq!((&answer["units"], &answer["deleted"]), (&json!([]), &json!([])));
    for (mutation, read) in [
        (
            json!({"op": "set_release_rating", "id": release_1, "value": null}),
            "rating",
        ),
        (
            json!({"op": "set_release_favorite", "id": release_1, "value": true}),
            "favorite",
        ),
        (json!({"op": "set_release_new", "id": release_1, "value": false}), "new"),
    ] {
        let answer = app.mutate(mutation.clone());
        assert_eq!(changed(&answer, "release", &release_1)[read], mutation["value"]);
    }
    let release = get_release(c, &release_1).unwrap().unwrap();
    assert_eq!((release.rating, release.favorite, release.new), (None, true, false));

    // A write that the library refuses is answered with the reason, and one that is not a write of
    // the app is rejected.
    let reason = app.mutate_refused(json!({"op": "set_release_rating", "id": release_1, "value": 900}));
    assert!(reason.contains("Rating"), "{reason}");
    app.mutate_refused(json!({"op": "set_release_rating", "id": "nope", "value": 1}));
    assert_eq!(app.post("/api/mutations", &json!({"op": "nope"})).status, 422);

    // While another process writes to the library, a write is answered as busy, for the browser
    // to send again.
    let lock = write_lock(c).unwrap();
    assert_eq!(app.post("/api/mutations", &rating).status, 503);
    assert_eq!(get_release(c, &release_1).unwrap().unwrap().rating, None);
    drop(lock);
    app.mutate(rating);
    assert_eq!(get_release(c, &release_1).unwrap().unwrap().rating, Some(4));

    // Collages: create, add to, remove from, rename, delete.
    let collage_releases = |name: &str| -> Vec<String> {
        get_collage_releases(c, name)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect()
    };
    let answer = app.mutate(json!({"op": "create_collage", "name": "Web"}));
    assert_eq!(
        changed(&answer, "collage", "Web"),
        &json!({"name": "Web", "releases": []})
    );
    // Creating it again is the same write sent twice.
    app.mutate(json!({"op": "create_collage", "name": "Web"}));
    for release in [&release_1, &release_2] {
        app.mutate(json!({"op": "add_release_to_collage", "name": "Web", "release": release}));
    }
    assert_eq!(collage_releases("Web"), [release_1.clone(), release_2.clone()]);
    let answer = app.mutate(json!({"op": "remove_release_from_collage", "name": "Web", "release": release_1}));
    assert_eq!(changed(&answer, "collage", "Web")["releases"], json!([release_2]));
    let answer = app.mutate(json!({"op": "rename_collage", "name": "Web", "new_name": "Web 2"}));
    assert_eq!(answer["deleted"], json!([{"kind": "collage", "id": "Web"}]));
    assert_eq!(changed(&answer, "collage", "Web 2")["releases"], json!([release_2]));
    assert!(app.library.source_dir().join("!collages/Web 2.toml").exists());
    app.mutate_refused(json!({"op": "create_collage", "name": "../escape"}));
    app.mutate_refused(json!({"op": "rename_collage", "name": "Web 2", "new_name": "../escape"}));
    for _ in 0..2 {
        app.mutate(json!({"op": "delete_collage", "name": "Web 2"}));
    }
    assert_eq!(list_collages(c).unwrap(), ["Rose Gold"]);

    // Playlists: the same, and a cover art.
    app.mutate(json!({"op": "create_playlist", "name": "Web"}));
    let answer = app.mutate(json!({"op": "add_track_to_playlist", "name": "Web", "track": track}));
    assert_eq!(
        changed(&answer, "playlist", "Web"),
        &json!({"name": "Web", "tracks": [track], "cover": null})
    );
    let cover = fs::read(testdata().join("Playlist 1/Lala Lisa.jpg")).unwrap();
    let reply = app.put("/api/playlists/Web/cover", "image/jpeg", &cover);
    assert_eq!(reply.status, 200);
    let version = changed(&reply.json(), "playlist", "Web")["cover"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(fs::read(get_playlist(c, "Web").unwrap().unwrap().cover_path.unwrap()).unwrap() == cover);
    assert!(app.get(&format!("/api/playlists/Web/cover?v={version}")).body == cover);
    let reply = app.delete("/api/playlists/Web/cover");
    assert_eq!(changed(&reply.json(), "playlist", "Web")["cover"], Value::Null);
    assert_eq!(app.get("/api/playlists/Web/cover").status, 404);
    app.mutate(json!({"op": "remove_track_from_playlist", "name": "Web", "track": track}));
    assert_eq!(get_playlist_tracks(c, "Web").unwrap().len(), 0);
    app.mutate(json!({"op": "rename_playlist", "name": "Web", "new_name": "Web 2"}));
    app.mutate(json!({"op": "delete_playlist", "name": "Web 2"}));
    assert!(get_playlist(c, "Web 2").unwrap().is_none());

    // The cover art of a release is served as it is, and as thumbnails that are made on request
    // and kept in the cache directory. Browsers keep them forever: a new cover art has a new URL.
    let url = format!("/api/releases/{release_1}/cover");
    assert_eq!(app.get(&url).status, 404);
    let reply = app.put(&url, "text/plain", &cover);
    assert_eq!(reply.status, 422);
    let reply = app.send("PUT", &url, None, "image/jpeg", &cover);
    assert_eq!(reply.status, 403);
    let reply = app.put(&url, "image/jpeg", &cover);
    assert_eq!(reply.status, 200);
    let version = changed(&reply.json(), "release", &release_1)["cover"]
        .as_str()
        .unwrap()
        .to_owned();
    let full = app.get(&format!("{url}?v={version}"));
    assert_eq!((full.status, full.header("content-type")), (200, "image/jpeg"));
    assert_eq!(full.header("cache-control"), "public, max-age=31536000, immutable");
    assert!(full.body == cover);
    let thumbnails = c.cache_dir.join("web-thumbnails");
    assert!(!thumbnails.exists());
    let small = app.get(&format!("{url}?v={version}&size=64"));
    assert_eq!((small.status, small.header("content-type")), (200, "image/jpeg"));
    assert_eq!(small.header("cache-control"), "public, max-age=31536000, immutable");
    assert!(small.body.len() < cover.len());
    assert!(small.body.starts_with(&[0xff, 0xd8]));
    assert_eq!(common::entry_names(&thumbnails).len(), 1);
    // The second request is served from the file.
    assert!(app.get(&format!("{url}?v={version}&size=64")).body == small.body);
    assert_eq!(common::entry_names(&thumbnails).len(), 1);
    // The cover art is smaller than the large thumbnail, so it is served in its place.
    assert!(app.get(&format!("{url}?v={version}&size=512")).body == cover);
    assert_eq!(app.get(&format!("{url}?size=100")).status, 400);
    // The thumbnails are disposable.
    fs::remove_dir_all(&thumbnails).unwrap();
    assert!(app.get(&format!("{url}?v={version}&size=64")).body == small.body);
    let reply = app.delete(&url);
    assert_eq!(changed(&reply.json(), "release", &release_1)["cover"], Value::Null);
    assert_eq!(app.get(&url).status, 404);

    // A deleted release is gone from the source directory, with its tracks.
    let answer = app.mutate(json!({"op": "delete_release", "id": release_2}));
    let deleted = answer["deleted"].as_array().unwrap();
    assert!(deleted.contains(&json!({"kind": "release", "id": release_2})));
    assert_eq!(deleted.iter().filter(|unit| unit["kind"] == "track").count(), 2);
    assert!(!app.library.source_dir().join("Test Release 2").exists());
    app.mutate(json!({"op": "delete_release", "id": release_2}));
}

/// A cover art that is replaced by another file of the same name leaves the cache as it was: the
/// cache has the path of the cover art only. The browsers are told of the new cover art
/// nonetheless, and none of them keeps the old one.
#[test]
fn test_web_cover_replaced_in_place() {
    let mut library = TestLibrary::new();
    let app = serve(&mut library, "");
    let c = &app.library.config;
    let release = app.library.release_id("Test Release 1");
    let url = format!("/api/releases/{release}/cover");
    let cover_path = app.library.source_dir().join("Test Release 1/cover.jpg");
    // The images are larger than the small thumbnail, and each has a size of its own.
    let images: Vec<Vec<u8>> = (0..5).map(|i| jpeg(100 + 20 * i, [50 * i as u8, 0, 0])).collect();
    let files: Vec<_> = (0..5)
        .map(|i| app.library.dir().join(format!("image-{i}.jpg")))
        .collect();
    for (file, image) in files.iter().zip(&images) {
        fs::write(file, image).unwrap();
    }
    let file = |i: usize| files[i].to_str().unwrap();
    let cached_cover = || get_release(c, &release).unwrap().unwrap().cover_image_path;

    // A browser listens for the changes.
    let events = app.agent.get(app.url("/api/events")).call().unwrap();
    let (event_tx, event_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (_, body) = events.into_parts();
        for line in BufReader::new(body.into_reader()).lines() {
            let Ok(line) = line else { return };
            if event_tx.send(line).is_err() {
                return;
            }
        }
    });
    let wait_for_event = |data: String| {
        let deadline = std::time::Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let line = event_rx.recv_timeout(left).expect("timed out waiting for an event");
            if line == format!("data: {data}") {
                return;
            }
        }
    };

    // The command line sets the first cover art of the release. Its path is new to the cache.
    assert_eq!(app.unit("release", &release)["data"]["cover"], Value::Null);
    music(app.library, &["releases", "set-cover", &release, file(0)]).run();
    assert_eq!(cached_cover(), Some(cover_path.clone()));
    let v0 = app.next_cover_version("release", &release, &Value::Null);
    let v0 = v0.as_str().unwrap();
    app.assert_cover(&format!("{url}?v={v0}"), &images[0], IMMUTABLE);
    let small_0 = app.get(&format!("{url}?v={v0}&size=64"));
    assert_eq!(small_0.header("cache-control"), IMMUTABLE);
    assert!(small_0.body != images[0]);

    // The command line replaces it with another image, at the same path. The unit of the release
    // gets another version and another hash, which the listening browser is told.
    music(app.library, &["releases", "set-cover", &release, file(1)]).run();
    assert_eq!(cached_cover(), Some(cover_path.clone()));
    let v1 = app.next_cover_version("release", &release, &json!(v0));
    let v1 = v1.as_str().unwrap();
    assert_eq!(v1.len(), 16);
    let unit = app.unit("release", &release);
    assert_eq!(
        app.get("/api/manifest").json()["units"]["release"][&release],
        unit["hash"]
    );
    wait_for_event(json!({"kind": "release", "id": release, "hash": unit["hash"]}).to_string());
    // The URL of the new version is of the new image, forever.
    app.assert_cover(&format!("{url}?v={v1}"), &images[1], IMMUTABLE);
    // A browser that still has the old version, or that has none, gets the new image too, but must
    // not keep it: the URL that it asked for is not that of the image.
    app.assert_cover(&format!("{url}?v={v0}"), &images[1], "no-cache");
    app.assert_cover(&url, &images[1], "no-cache");
    app.assert_cover(&format!("{url}?v="), &images[1], "no-cache");
    app.assert_cover(&format!("{url}?v=0000000000000000"), &images[1], "no-cache");
    // The thumbnails are of the new image, and follow the same rules.
    let small_1 = app.get(&format!("{url}?v={v1}&size=64"));
    assert_eq!((small_1.status, small_1.header("cache-control")), (200, IMMUTABLE));
    assert!(small_1.body != small_0.body && small_1.body != images[1]);
    app.assert_cover(&format!("{url}?v={v0}&size=64"), &small_1.body, "no-cache");
    app.assert_cover(&format!("{url}?size=64"), &small_1.body, "no-cache");
    app.assert_cover(&format!("{url}?v={v1}&size=64"), &small_1.body, IMMUTABLE);

    // Another program overwrites the file, and nothing updates the cache.
    fs::write(&cover_path, &images[2]).unwrap();
    let v2 = app.next_cover_version("release", &release, &json!(v1));
    let v2 = v2.as_str().unwrap();
    assert!(v2 != v0);
    app.assert_cover(&format!("{url}?v={v2}"), &images[2], IMMUTABLE);
    app.assert_cover(&format!("{url}?v={v1}"), &images[2], "no-cache");
    let small_2 = app.get(&format!("{url}?v={v2}&size=64"));
    assert_eq!(small_2.header("cache-control"), IMMUTABLE);
    assert!(small_2.body != small_1.body && small_2.body != images[2]);

    // Another program moves a file over it.
    fs::rename(&files[3], &cover_path).unwrap();
    let v3 = app.next_cover_version("release", &release, &json!(v2));
    let v3 = v3.as_str().unwrap();
    app.assert_cover(&format!("{url}?v={v3}"), &images[3], IMMUTABLE);
    app.assert_cover(&format!("{url}?v={v2}"), &images[3], "no-cache");

    // The web app replaces it, and answers with the new version.
    let reply = app.put(&url, "image/jpeg", &images[4]);
    assert_eq!(reply.status, 200);
    assert_eq!(cached_cover(), Some(cover_path.clone()));
    let v4 = changed(&reply.json(), "release", &release)["cover"].clone();
    let v4 = v4.as_str().unwrap();
    assert!(![v0, v1, v2, v3].contains(&v4));
    app.assert_cover(&format!("{url}?v={v4}"), &images[4], IMMUTABLE);
    app.assert_cover(&format!("{url}?v={v3}"), &images[4], "no-cache");

    // The same image again is another version: a version is not a hash of the image.
    let reply = app.put(&url, "image/jpeg", &images[4]);
    let v5 = changed(&reply.json(), "release", &release)["cover"].clone();
    let v5 = v5.as_str().unwrap();
    assert!(v5 != v4);
    app.assert_cover(&format!("{url}?v={v5}"), &images[4], IMMUTABLE);

    // Another program removes the file, and nothing updates the cache: the release has no cover
    // art, though the cache still has its path. The file comes back as a new version.
    fs::remove_file(&cover_path).unwrap();
    assert_eq!(app.next_cover_version("release", &release, &json!(v5)), Value::Null);
    assert_eq!(cached_cover(), Some(cover_path.clone()));
    assert_eq!(app.get(&format!("{url}?v={v5}")).status, 404);
    assert_eq!(app.get(&format!("{url}?v={v5}&size=64")).status, 404);
    fs::write(&cover_path, &images[0]).unwrap();
    let v6 = app.next_cover_version("release", &release, &Value::Null);
    let v6 = v6.as_str().unwrap();
    assert!(![v0, v5].contains(&v6));
    app.assert_cover(&format!("{url}?v={v6}"), &images[0], IMMUTABLE);

    // The other releases did not change in all of this.
    let release_2 = app.library.release_id("Test Release 2");
    assert_eq!(app.unit("release", &release_2)["data"]["cover"], Value::Null);

    // Playlists: the same. The playlist of the test library has a cover art.
    let url = "/api/playlists/Lala%20Lisa/cover";
    let cover_path = app.library.source_dir().join("!playlists/Lala Lisa.jpg");
    let cached_cover = || get_playlist(c, "Lala Lisa").unwrap().unwrap().cover_path;
    let original = fs::read(&cover_path).unwrap();
    assert_eq!(cached_cover(), Some(cover_path.clone()));
    let p0 = app.unit("playlist", "Lala Lisa")["data"]["cover"].clone();
    let p0 = p0.as_str().unwrap();
    app.assert_cover(&format!("{url}?v={p0}"), &original, IMMUTABLE);
    app.assert_cover(url, &original, "no-cache");
    // The version of a release's cover art is not that of a playlist's.
    app.assert_cover(&format!("{url}?v={v6}"), &original, "no-cache");

    // The command line replaces it at the same path.
    music(app.library, &["playlists", "set-cover", "Lala Lisa", file(1)]).run();
    assert_eq!(cached_cover(), Some(cover_path.clone()));
    let p1 = app.next_cover_version("playlist", "Lala Lisa", &json!(p0));
    let p1 = p1.as_str().unwrap();
    let unit = app.unit("playlist", "Lala Lisa");
    wait_for_event(json!({"kind": "playlist", "id": "Lala Lisa", "hash": unit["hash"]}).to_string());
    app.assert_cover(&format!("{url}?v={p1}"), &images[1], IMMUTABLE);
    app.assert_cover(&format!("{url}?v={p0}"), &images[1], "no-cache");
    let small_1 = app.get(&format!("{url}?v={p1}&size=64"));
    assert_eq!((small_1.status, small_1.header("cache-control")), (200, IMMUTABLE));
    app.assert_cover(&format!("{url}?v={p0}&size=64"), &small_1.body, "no-cache");

    // Another program overwrites the file.
    fs::write(&cover_path, &images[2]).unwrap();
    let p2 = app.next_cover_version("playlist", "Lala Lisa", &json!(p1));
    let p2 = p2.as_str().unwrap();
    app.assert_cover(&format!("{url}?v={p2}"), &images[2], IMMUTABLE);
    app.assert_cover(&format!("{url}?v={p1}"), &images[2], "no-cache");
    let small_2 = app.get(&format!("{url}?v={p2}&size=64"));
    assert!(small_2.body != small_1.body && small_2.body != images[2]);

    // The web app replaces it.
    let reply = app.put(url, "image/jpeg", &images[4]);
    assert_eq!(reply.status, 200);
    assert_eq!(cached_cover(), Some(cover_path.clone()));
    let p3 = changed(&reply.json(), "playlist", "Lala Lisa")["cover"].clone();
    let p3 = p3.as_str().unwrap();
    assert!(![p0, p1, p2].contains(&p3));
    app.assert_cover(&format!("{url}?v={p3}"), &images[4], IMMUTABLE);
    app.assert_cover(&format!("{url}?v={p2}"), &images[4], "no-cache");

    // Another program removes the file.
    fs::remove_file(&cover_path).unwrap();
    assert_eq!(app.next_cover_version("playlist", "Lala Lisa", &json!(p3)), Value::Null);
    assert_eq!(app.get(&format!("{url}?v={p3}")).status, 404);

    // The release's cover art is as it was.
    assert_eq!(app.unit("release", &release)["data"]["cover"], json!(v6));
}

#[test]
fn test_web_configuration() {
    let mut library = TestLibrary::new();
    let app = serve(
        &mut library,
        "# The settings of the interface.\n[web.ui]\nsidebar_width = 200 # Narrow.\n\n\
         [web.ui.tables.releases]\n# By date.\nsort = [\"-added_at\"]\n",
    );
    let config_path = &app.library.config_path;
    let text = fs::read_to_string(config_path).unwrap();
    let ui = |app: &WebApp| app.units("ui").remove(0);
    assert_eq!(ui(&app)["sidebar_width"], 200);

    // The settings of the interface are written to the configuration file, which keeps the rest
    // of its text: the comments, the order, and the other options.
    let answer = app.mutate(json!({"op": "set_ui", "key": "sidebar_width", "value": 240}));
    assert_eq!(changed(&answer, "ui", "ui")["sidebar_width"], 240);
    let sort = json!({"op": "set_ui", "key": "tables.releases.sort", "value": ["artists", "-year"]});
    app.mutate(sort);
    let columns = json!({"op": "set_ui", "key": "tables.tracks.columns", "value": ["position", "title"]});
    app.mutate(columns);
    let widths = json!({"op": "set_ui", "key": "tables.releases.widths", "value": {"title": 320}});
    app.mutate(widths);
    app.mutate(json!({"op": "set_ui", "key": "detail_split", "value": 0.5}));
    let expected = text
        .replace(
            "sidebar_width = 200 # Narrow.\n",
            "sidebar_width = 240 # Narrow.\ndetail_split = 0.5\n",
        )
        .replace(
            "sort = [\"-added_at\"]\n\n",
            "sort = [\"artists\", \"-year\"]\nwidths = { title = 320 }\n\n\
             [web.ui.tables.tracks]\ncolumns = [\"position\", \"title\"]\n\n",
        );
    assert_eq!(fs::read_to_string(config_path).unwrap(), expected);
    assert_eq!(
        ui(&app),
        json!({
            "sidebar_width": 240,
            "detail_width": null,
            "detail_split": 0.5,
            "tables": {
                "releases": {"columns": null, "auto_columns": null, "widths": {"title": 320}, "sort": ["artists", "-year"]},
                "tracks": {"columns": ["position", "title"], "auto_columns": null, "widths": {}, "sort": null},
            },
        })
    );
    // Null unsets an option.
    app.mutate(json!({"op": "set_ui", "key": "detail_split", "value": null}));
    let expected = expected.replace("detail_split = 0.5\n", "");
    assert_eq!(fs::read_to_string(config_path).unwrap(), expected);

    // The browser can only set the options of the interface, and only to values that the
    // configuration accepts. A refused write leaves the file as it was.
    for (key, value) in [
        ("sidebar_width", json!("wide")),
        ("detail_split", json!(3)),
        ("tables.releases.sort", json!([1])),
        ("tables.nope.sort", json!(["title"])),
        ("nope", json!(1)),
        ("../port", json!(1)),
    ] {
        let reason = app.mutate_refused(json!({"op": "set_ui", "key": key, "value": value}));
        assert!(reason.contains("web.ui"), "{reason}");
    }
    assert_eq!(fs::read_to_string(config_path).unwrap(), expected);
    assert_eq!(common::entry_names(app.library.dir()).len(), 4);

    // A configuration file that cannot be written refuses the setting, and says so.
    let mut permissions = fs::metadata(config_path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(config_path, permissions.clone()).unwrap();
    let reason = app.mutate_refused(json!({"op": "set_ui", "key": "sidebar_width", "value": 300}));
    assert!(reason.contains("The setting was not saved"), "{reason}");
    assert_eq!(ui(&app)["sidebar_width"], 240);
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(config_path, permissions).unwrap();

    // A configuration that was edited by hand is read on `web reload`, and not when a setting of the
    // interface is written. Here it restricts the hosts that the app answers to, which rejects a
    // page that reaches the server by another name.
    let edited = expected.replace("[web]\n", "[web]\nallowed_hosts = [\"music.example\"]\n");
    fs::write(config_path, &edited).unwrap();
    app.mutate(json!({"op": "set_ui", "key": "sidebar_width", "value": 250}));
    let edited = edited.replace("sidebar_width = 240", "sidebar_width = 250");
    assert_eq!(fs::read_to_string(config_path).unwrap(), edited);
    assert_eq!(ui(&app)["sidebar_width"], 250);
    music(app.library, &["web", "reload"]).run();
    assert!(retry_for(TIMEOUT, || app.get("/api/manifest").status == 403));
    let reply = app
        .agent
        .get(app.url("/api/manifest"))
        .header("Host", "music.example")
        .call()
        .unwrap();
    assert_eq!(reply.status(), 200);

    // An invalid configuration is rejected, and the server keeps the one that it has.
    fs::write(config_path, expected.replace("[web]\n", "[web]\nallowed_hosts = 1\n")).unwrap();
    music(app.library, &["web", "reload"]).exits(1).run();
    assert_eq!(app.get("/api/manifest").status, 403);

    // `web stop` stops the daemon.
    fs::write(config_path, expected).unwrap();
    music(app.library, &["web", "stop"]).run();
    assert!(retry_for(TIMEOUT, || app
        .agent
        .get(app.url("/api/manifest"))
        .call()
        .is_err()));
    music(app.library, &["web", "stop"]).exits(1).run();
}
