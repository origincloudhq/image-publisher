//! The API client against a local fake of the metadata, storage and operator
//! APIs.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use image_publisher::cloud::{Cloud, Config};
use image_publisher::platform::{Build, Platform, State};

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
            seen.lock()
                .unwrap()
                .push((line, authorization, String::from_utf8(body).unwrap()));
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}",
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
            "family":"almalinux-9","is_family_current":{current},"source_sha256":"{DIGEST}"}}"#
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

#[test]
fn publishes_lists_and_promotes_with_the_right_tokens() {
    let (url, log) = serve(answer);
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
    let family = catalog.family("almalinux-9").unwrap();
    let build = Build {
        url: "https://vendor.test/image-20261116.qcow2".into(),
        sha256: DIGEST.into(),
        date: Some("2026-11-16".into()),
    };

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
        body("POST /v1beta1/projects/p/zones/z/snapshots?requestId=")["sourceVolume"],
        "//pvs.origincloudapis.eu/projects/p/zones/z/volumes/vol-1"
    );
    let registered = body("POST /v1/public-images");
    assert_eq!(registered["source_sha256"], DIGEST);
    assert_eq!(
        registered["block_device_specs"][0]["snapshot_id"],
        "snapshot-1"
    );
}
