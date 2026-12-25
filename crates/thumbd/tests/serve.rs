//! thumbd answering WTF's client (wtf-core `service`) over real HTTP on
//! localhost: thumbnails, metadata, refusals, failures, enqueue.

use std::path::{Path, PathBuf};

use thumbd::{Config, Server};
use wtf_core::config::ServerConfig;
use wtf_core::service::{Fetch, Service};
use wtf_core::thumbs::{Cache, ThumbSize, Thumbnailer};
use wtf_core::tools::Tools;

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("thumbd-e2e-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Rig {
    base: PathBuf,
    root: PathBuf,
    server: Option<Server>,
    url: String,
}

impl Rig {
    fn new(name: &str) -> Rig {
        let base = temp(name);
        let root = base.join("library");
        std::fs::create_dir_all(root.join("plates")).unwrap();
        let config = Config {
            bind: "127.0.0.1:0".into(),
            roots: vec![root.clone()],
            cache_dir: base.join("server-cache"),
            workers: 2,
            background_jobs: 1,
            ..Config::default()
        };
        let server = Server::start(&config).unwrap();
        let url = format!("http://{}", server.addr());
        Rig { base, root, server: Some(server), url }
    }

    /// WTF's client, with the library mapped to itself (on the server it's
    /// the same folder).
    fn client(&self) -> Service {
        let config = ServerConfig {
            thumb_service: self.url.clone(),
            thumb_map: [(self.base.to_str().unwrap().to_owned(), self.base.to_str().unwrap().to_owned())]
                .into(),
            ..ServerConfig::default()
        };
        Service::new(&config).unwrap()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(s) = self.server.take() {
            s.stop();
        }
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn png(path: &Path, w: u32, h: u32) {
    image::RgbImage::from_fn(w, h, |x, _| image::Rgb([(x % 256) as u8, 90, 160])).save(path).unwrap();
}

#[test]
fn thumbnails_and_metadata_over_http() {
    let rig = Rig::new("basic");
    // A space and a plus: both must survive the query string.
    let plate = rig.root.join("plates/sh 010+v2.png");
    png(&plate, 1920, 1080);
    let s = rig.client();

    let Fetch::Got(jpeg) = s.thumb(&plate, ThumbSize::Grid) else { panic!("no thumbnail") };
    let img = image::load_from_memory(&jpeg).unwrap();
    assert_eq!((img.width(), img.height()), (352, 198));
    let Fetch::Got(jpeg) = s.thumb(&plate, ThumbSize::Preview) else { panic!("no preview") };
    assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 768);

    let Fetch::Got(meta) = s.meta(&plate) else { panic!("no metadata") };
    assert_eq!(meta.size, std::fs::metadata(&plate).unwrap().len());
    assert!(meta.error.is_none());

    // Not an image: thumbd tried and says why, and WTF shouldn't retry.
    let bad = rig.root.join("plates/broken.png");
    std::fs::write(&bad, b"not a png").unwrap();
    assert!(matches!(s.thumb(&bad, ThumbSize::Grid), Fetch::Failed(why) if !why.is_empty()));

    // Outside the roots, or not there: made locally instead.
    let outside = rig.base.join("secret.png");
    png(&outside, 64, 64);
    assert_eq!(s.thumb(&outside, ThumbSize::Grid), Fetch::Here);
    assert_eq!(s.thumb(&rig.root.join("plates/gone.png"), ThumbSize::Grid), Fetch::Here);
    // None of that marked the server down.
    assert!(s.is_up());
}

#[test]
fn raw_api_answers() {
    let rig = Rig::new("raw");
    let plate = rig.root.join("plates/a.png");
    png(&plate, 640, 360);
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let get = |url: String| {
        let mut r = agent.get(url).call().unwrap();
        (r.status().as_u16(), r.body_mut().read_to_string().unwrap_or_default())
    };
    let (status, body) = get(format!("{}/health", rig.url));
    assert_eq!(status, 200);
    let health: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(health["service"], "thumbd");

    let path = plate.to_str().unwrap();
    // Windows temp paths have backslashes and colons: not URL characters.
    let enc: String = path
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    assert_eq!(get(format!("{}/thumb?path={enc}&size=grid", rig.url)).0, 200);
    assert_eq!(get(format!("{}/meta?path={enc}&v=999", rig.url)).0, 409, "other metadata version");
    assert_eq!(get(format!("{}/thumb?path={enc}&size=huge", rig.url)).0, 400);
    assert_eq!(get(format!("{}/thumb?path=relative.png", rig.url)).0, 400);
    assert_eq!(get(format!("{}/nope", rig.url)).0, 404);

    let body = serde_json::json!([{ "path": path, "size": "grid" }, { "path": "/etc/passwd" }]).to_string();
    let mut r = agent.post(format!("{}/enqueue", rig.url)).send(body).unwrap();
    assert_eq!(r.status().as_u16(), 202);
    assert_eq!(r.body_mut().read_to_string().unwrap(), "1 queued", "only the allowed path");
}

#[test]
fn wtf_thumbnailer_uses_the_service_and_caches_locally() {
    let rig = Rig::new("client");
    let plate = rig.root.join("plates/sh020.png");
    png(&plate, 1000, 500);
    let mut t =
        Thumbnailer::new(Cache::open(&rig.base.join("client-cache"), 64 << 20).unwrap(), Tools::find());
    t.service = Some(rig.client());
    assert!(t.served(&plate));

    let file = t.thumbnail(&plate, ThumbSize::Grid).unwrap();
    assert!(file.starts_with(rig.base.join("client-cache")));
    assert_eq!(image::image_dimensions(&file).unwrap(), (352, 176));
    assert!(t.meta(&plate).error.is_none());

    // A file too big to read over a share: thumbd's answer or a cached one
    // only. One outside thumbd's roots isn't decoded here unasked.
    let big = rig.root.join("plates/big.png");
    png(&big, 2000, 1000);
    assert!(matches!(t.without_decoding(&big, ThumbSize::Preview), Some(Ok(_))));
    let outside = rig.base.join("outside.png");
    png(&outside, 2000, 1000);
    assert!(t.without_decoding(&outside, ThumbSize::Grid).is_none());
    assert!(t.thumbnail(&outside, ThumbSize::Grid).is_ok(), "asked for: made here");
    assert!(matches!(t.without_decoding(&outside, ThumbSize::Grid), Some(Ok(_))), "now cached");

    // thumbd gone (nothing listening on the address): the next one is a
    // local cache hit, and a new one is made locally, with the service
    // left alone after the one refused connection.
    let down = ServerConfig {
        thumb_service: "http://127.0.0.1:9".into(),
        thumb_map: [(rig.base.to_str().unwrap().to_owned(), rig.base.to_str().unwrap().to_owned())].into(),
        ..ServerConfig::default()
    };
    t.service = Service::new(&down);
    assert!(t.thumbnail(&plate, ThumbSize::Grid).is_ok(), "cache hit");
    let other = rig.root.join("plates/sh030.png");
    png(&other, 800, 400);
    assert_eq!(image::image_dimensions(t.thumbnail(&other, ThumbSize::Grid).unwrap()).unwrap(), (352, 176));
    assert!(!t.served(&other), "resting after a refused connection");
}

#[test]
fn viewer_sizes_over_http() {
    let rig = Rig::new("viewer");
    let plate = rig.root.join("plates/wide.png");
    png(&plate, 3200, 1600);
    let s = rig.client();

    // Large is a JPEG about 2.5K across; full every pixel, as PNG.
    let Fetch::Got(jpeg) = s.thumb(&plate, ThumbSize::Large) else { panic!("no large") };
    assert_eq!(image::guess_format(&jpeg).unwrap(), image::ImageFormat::Jpeg);
    assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 2560);
    let Fetch::Got(png_bytes) = s.thumb(&plate, ThumbSize::Full) else { panic!("no full") };
    assert_eq!(image::guess_format(&png_bytes).unwrap(), image::ImageFormat::Png);
    let full = image::load_from_memory(&png_bytes).unwrap();
    assert_eq!((full.width(), full.height()), (3200, 1600));
    assert!(rig.base.join("server-cache/full").read_dir().unwrap().next().is_some(), "kept apart");

    // The client keeps a full frame in its own PNG cache, too.
    let mut t = Thumbnailer::new(Cache::open(&rig.base.join("c"), 64 << 20).unwrap(), Tools::find());
    t.full = Some(Cache::open(&rig.base.join("c/full"), 64 << 20).unwrap().png());
    t.service = Some(rig.client());
    let f = t.frame(&plate, ThumbSize::Full, None).unwrap();
    assert!(f.starts_with(rig.base.join("c/full")) && f.extension().unwrap() == "png");
    // Without one, a full frame is refused rather than crowding thumbnails.
    t.full = None;
    assert!(t.frame(&plate, ThumbSize::Full, None).is_err());

    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let status = |q: &str| agent.get(format!("{}/thumb?{q}", rig.url)).call().unwrap().status().as_u16();
    let path = plate.to_str().unwrap().replace('\\', "%5C").replace(':', "%3A");
    assert_eq!(status(&format!("path={path}&size=large&at=1.5")), 200, "at is ignored for a still");
    assert_eq!(status(&format!("path={path}&size=large&at=-1")), 400);
    assert_eq!(status(&format!("path={path}&size=large&at=soon")), 400);
    // Full frames aren't made on a guess.
    let body = serde_json::json!([{ "path": plate, "size": "full" }]).to_string();
    let mut r = agent.post(format!("{}/enqueue", rig.url)).send(body).unwrap();
    assert_eq!(r.body_mut().read_to_string().unwrap(), "0 queued");
}

#[test]
fn looks_are_asked_for_and_echoed() {
    let rig = Rig::new("look");
    let exr = rig.root.join("plates/grey.exr");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=0x808080:s=320x180", "-frames:v", "1"])
        .args(["-pix_fmt", "gbrpf32le"])
        .arg(&exr)
        .status();
    if !made.is_ok_and(|s| s.success()) {
        eprintln!("skipped: no ffmpeg with the EXR encoder");
        return;
    }
    let s = rig.client();
    // Two looks, two different pictures, each made through the look asked.
    let pixel = |look: &str| {
        let Fetch::Got(jpeg) = s.frame(&exr, ThumbSize::Grid, None, Some(look)) else { panic!("no {look}") };
        image::load_from_memory(&jpeg).unwrap().to_rgb8().get_pixel(10, 10).0[0]
    };
    let (aces, flat) = (pixel("aces-1.0-sdr+lin-rec709"), pixel("untonemapped+lin-rec709"));
    assert_ne!(aces, flat, "the look reached thumbd");
    // A space the client set by hand comes along too, for any file.
    let forced = pixel("aces-1.0-sdr+lin-rec709+srgb");
    assert!(forced.abs_diff(aces) > 10, "{forced} vs {aces}: the forced space reached thumbd");
    let png = rig.root.join("plates/grey.png");
    image::RgbImage::from_pixel(32, 32, image::Rgb([128; 3])).save(&png).unwrap();
    let Fetch::Got(jpeg) = s.frame(&png, ThumbSize::Grid, None, Some("aces-1.0-sdr+lin-rec709+arri-logc3"))
    else {
        panic!("no forced png")
    };
    let v = image::load_from_memory(&jpeg).unwrap().to_rgb8().get_pixel(10, 10).0[0];
    assert!(v.abs_diff(128) > 10, "{v}: a png through the view");

    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let path = exr.to_str().unwrap().replace('\\', "%5C").replace(':', "%3A");
    let r = agent.get(format!("{}/thumb?path={path}&look=untonemapped%2Bacescg", rig.url)).call().unwrap();
    assert_eq!(r.headers().get("x-wtf-look").unwrap(), "untonemapped+acescg");
    let bad = agent.get(format!("{}/thumb?path={path}&look=filmic", rig.url)).call().unwrap();
    assert_eq!(bad.status().as_u16(), 400);

    // A thumbd from before looks answers without saying which it used: the
    // client makes that picture itself rather than show the wrong one.
    let old = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", old.server_addr().to_ip().unwrap());
    let answer = std::thread::spawn(move || {
        for _ in 0..2 {
            let req = old.recv().unwrap();
            let _ = req.respond(tiny_http::Response::from_data(vec![0xFF, 0xD8, 0xFF, 0xD9]));
        }
    });
    let base = rig.base.to_str().unwrap().to_owned();
    let stale = Service::new(&ServerConfig {
        thumb_service: url,
        thumb_map: [(base.clone(), base)].into(),
        ..ServerConfig::default()
    })
    .unwrap();
    assert!(matches!(stale.frame(&exr, ThumbSize::Grid, None, Some("aces-1.0-sdr+lin-rec709")), Fetch::Here));
    assert!(matches!(stale.frame(&exr, ThumbSize::Grid, None, None), Fetch::Got(_)), "no look asked: taken");
    answer.join().unwrap();
}
