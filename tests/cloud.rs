//! The API client against a local fake of the metadata, storage and operator
//! APIs.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use image_publisher::cloud::{Cloud, Config};
use image_publisher::platform::{Build, Deletion, Platform, State};

mod common;

type Log = Arc<Mutex<Vec<(String, String, String)>>>;

/// Answers each request with what `answer` says for its request line, and
/// logs (request line, authorization, body).
fn serve(answer: fn(&str) -> String) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log = Log::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let (mut length, mut authorization) = (0, String::new());
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                let (name, value) = header.split_once(':').unwrap();
                match name.to_ascii_lowercase().as_str() {
                    "content-length" => length = value.trim().parse().unwrap(),
                    "authorization" => authorization = value.trim().to_string(),
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let line = line.trim_end_matches(" HTTP/1.1\r\n").to_string();
            let reply = answer(&line);
            // A reply may start with its status line.
            let (status, reply) = match reply.strip_prefix("HTTP ") {
                Some(rest) => rest.split_once('\n').unwrap(),
                None => ("200 OK", reply.as_str()),
            };
            seen.lock()
                .unwrap()
                .push((line, authorization, String::from_utf8(body).unwrap()));
            write!(
                stream,
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    (url, log)
}

const DIGEST: &str = "abababababababababababababababababababababababababababababababab";

fn answer(line: &str) -> String {
    let done = |response: &str| format!(r#"{{"name":"op","done":true,"response":{response}}}"#);
    let image = |current| {
        format!(
            r#"{{"id":"img-1","architecture":"X86_64","status":"AVAILABLE","deprecate_time":null,
            "family":"almalinux-9","is_family_current":{current},"creation_time":"2026-11-16T00:00:00Z","source_sha256":"{DIGEST}"}}"#
        )
    };
    match line {
        "PUT /latest/api/token" => "session".into(),
        l if l.contains("audience=origincloud:operator-api") => {
            r#"{"access_token":"operator"}"#.into()
        }
        l if l.starts_with("GET /latest/") => r#"{"access_token":"storage"}"#.into(),
        l if l.contains("volumes:import") => r#"{"name":"projects/p/zones/z/operations/1"}"#.into(),
        "GET /v1beta1/projects/p/zones/z/operations/1" => done(&format!(
            r#"{{"name":"projects/p/zones/z/volumes/vol-1","sourceSha256":"{DIGEST}"}}"#
        )),
        l if l.contains(":protect") => done("{}"),
        l if l.contains("/snapshots") => {
            done(r#"{"name":"projects/p/zones/z/snapshots/snapshot-1"}"#)
        }
        "GET /v1/public-images" => format!(r#"{{"images":[{}]}}"#, image(false)),
        "POST /v1/public-images" => image(false),
        "POST /v1/public-images/img-1/promote-family" => image(true),
        other => panic!("unexpected request {other}"),
    }
}

fn client(url: String) -> Cloud {
    Cloud::new(Config {
        operator_url: url.clone(),
        storage_url: url.clone(),
        metadata_url: url,
        project: "p".into(),
        zone: "z".into(),
        organization: "org".into(),
        probe_command: "unused".into(),
        poll_interval: Duration::from_millis(1),
    })
}

fn build() -> Build {
    Build {
        url: "https://vendor.test/image-20261116.qcow2".into(),
        sha256: DIGEST.into(),
        date: Some("2026-11-16".into()),
    }
}

/// The body that registers an image of the shipped catalog's `slug`.
fn registration(slug: &str) -> serde_json::Value {
    let (url, log) = serve(answer);
    let catalog = common::catalog();
    client(url)
        .publish(catalog.family(slug).unwrap(), &build())
        .unwrap();
    let log = log.lock().unwrap();
    let (_, _, body) = log
        .iter()
        .find(|(l, _, _)| l == "POST /v1/public-images")
        .unwrap();
    serde_json::from_str(body).unwrap()
}

#[test]
fn only_a_family_with_a_config_schema_sends_its_version() {
    let container = registration("origin-linux-13-container");
    assert_eq!(container["config_schema_version"], 1);
    assert_eq!(container.get("default_user"), None);

    let other = registration("almalinux-9");
    assert_eq!(other["default_user"], "almalinux");
    assert_eq!(other.get("config_schema_version"), None);
}

#[test]
fn publishes_lists_and_promotes_with_the_right_tokens() {
    let (url, log) = serve(answer);
    let cloud = client(url);
    let catalog = common::catalog();
    let family = catalog.family("almalinux-9").unwrap();
    let build = build();

    assert_eq!(cloud.publish(family, &build).unwrap(), "img-1");
    assert_eq!(cloud.images(family).unwrap()[0].state, State::Unpromoted);
    cloud.promote(family, "img-1").unwrap();

    let log = log.lock().unwrap();
    for (line, authorization, _) in log.iter() {
        if line.contains("/v1/public-images") {
            assert_eq!(authorization, "Bearer operator", "{line}");
        } else if line.contains("/v1beta1/") {
            assert_eq!(authorization, "Bearer storage", "{line}");
        }
    }
    let body = |wanted: &str| {
        let (_, _, body) = log.iter().find(|(l, _, _)| l.starts_with(wanted)).unwrap();
        serde_json::from_str::<serde_json::Value>(body).unwrap()
    };
    let import = body("POST /v1beta1/projects/p/zones/z/volumes:import");
    assert_eq!(import["sourceSha256"], DIGEST);
    assert_eq!(import["volume"]["sizeGib"], 10);
    assert_eq!(
        import["volume"]["tags"]["image-publisher-family"],
        "almalinux-9"
    );
    assert_eq!(
        body("POST /v1beta1/projects/p/zones/z/snapshots?requestId=")["sourceVolume"],
        "//pvs.origincloudapis.eu/projects/p/zones/z/volumes/vol-1"
    );
    let registered = body("POST /v1/public-images");
    assert_eq!(registered["source_sha256"], DIGEST);
    assert_eq!(
        body("POST /v1beta1/projects/p/zones/z/snapshots?requestId=")["tags"]["image-publisher-sha256"],
        DIGEST
    );
    assert_eq!(
        registered["block_device_specs"][0]["snapshot_id"],
        "snapshot-1"
    );
}

fn cleanup_answer(line: &str) -> String {
    let snapshot = |id: &str| {
        format!(
            r#"{{"name":"projects/p/zones/z/snapshots/{id}","sizeGib":10,"protectionState":"PROTECTED",
            "sourceVolume":"//pvs.origincloudapis.eu/projects/p/zones/z/volumes/{id}",
            "tags":{{"image-publisher-family":"almalinux-9","image-publisher-sha256":"{DIGEST}"}}}}"#
        )
    };
    match line {
        "PUT /latest/api/token" => "session".into(),
        l if l.starts_with("GET /latest/") => r#"{"access_token":"t"}"#.into(),
        "GET /v1beta1/projects/p/zones/z/snapshots" => format!(
            r#"{{"snapshots":[{},{{"name":"someone-elses"}}],"nextPageToken":"a+b="}}"#,
            snapshot("free")
        ),
        "GET /v1beta1/projects/p/zones/z/snapshots?pageToken=a%2Bb%3D" => format!(
            r#"{{"snapshots":[{},{}]}}"#,
            snapshot("cloned"),
            snapshot("late")
        ),
        l if l.contains("/cloned:unprotect") => {
            "HTTP 400 Bad Request\n{\"error\":{\"status\":\"FAILED_PRECONDITION\",\"message\":\"clones\"}}"
                .into()
        }
        l if l.contains("/late:unprotect") => {
            r#"{"name":"op","done":true,"error":{"code":9,"message":"clones"}}"#.into()
        }
        l if l.contains("/free:unprotect") => r#"{"name":"op","done":true,"response":{}}"#.into(),
        l if l.starts_with("DELETE /v1beta1/projects/p/zones/z/snapshots/free?requestId=") => {
            r#"{"name":"op","done":true,"response":{}}"#.into()
        }
        "GET /v1beta1/projects/p/zones/z/volumes" => {
            r#"{"volumes":[{"name":"someone-elses"}],"nextPageToken":"n"}"#.into()
        }
        "GET /v1beta1/projects/p/zones/z/volumes?pageToken=n" => {
            r#"{"volumes":[{"name":"projects/p/zones/z/volumes/vol-1","tags":{"image-publisher-family":"almalinux-9"}}]}"#.into()
        }
        l if l.starts_with("DELETE /v1beta1/projects/p/zones/z/volumes/vol-1?requestId=") => {
            r#"{"name":"op","done":true,"response":{}}"#.into()
        }
        "DELETE /v1/public-images/img-1" => "HTTP 204 No Content\n".into(),
        other => panic!("unexpected request {other}"),
    }
}

#[test]
fn deletes_images_and_snapshots_and_recognises_clones() {
    let (url, _) = serve(cleanup_answer);
    let cloud = Cloud::new(Config {
        operator_url: url.clone(),
        storage_url: url.clone(),
        metadata_url: url,
        project: "p".into(),
        zone: "z".into(),
        organization: "org".into(),
        probe_command: "unused".into(),
        poll_interval: Duration::from_millis(1),
    });
    let catalog = common::catalog();

    cloud.delete_image("img-1").unwrap();
    let snapshots = cloud
        .snapshots(catalog.family("almalinux-9").unwrap())
        .unwrap();
    let deletions: Vec<_> = snapshots
        .iter()
        .map(|s| cloud.delete_snapshot(s).unwrap())
        .collect();
    assert_eq!(
        deletions,
        [Deletion::Deleted, Deletion::HasClones, Deletion::HasClones]
    );
    assert_eq!(
        snapshots[0].source_volume.as_deref(),
        Some("projects/p/zones/z/volumes/free")
    );
    let volumes = cloud
        .volumes(catalog.family("almalinux-9").unwrap())
        .unwrap();
    assert_eq!(volumes, ["projects/p/zones/z/volumes/vol-1"]);
    cloud.delete_volume(&volumes[0]).unwrap();
}
