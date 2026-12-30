use crate::{controller::default_format, settings::Settings};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use yt_download::{Download, Manager};

const ORIGIN: &str = "chrome-extension://acokhkbfnonnllampaadpbnjceafjmfd/";
const HOST: &str = "app.ytdownload.bridge";
fn write(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    f.write_all(data)?;
    f.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    f.persist(path)?;
    Ok(())
}
pub fn install(home: &Path) -> Result<PathBuf> {
    let support = home.join("Library/Application Support");
    let root = support.join("yt-download");
    let dir = root.join("extension");
    fs::create_dir_all(&dir)?;
    for (name, data) in [
        ("manifest.json", include_str!("../extension/manifest.json")),
        ("background.js", include_str!("../extension/background.js")),
        ("popup.html", include_str!("../extension/popup.html")),
        ("popup.js", include_str!("../extension/popup.js")),
    ] {
        write(&dir.join(name), data.as_bytes(), 0o600)?;
    }
    let mut exe = tempfile::NamedTempFile::new_in(&root)?;
    std::io::copy(&mut fs::File::open(std::env::current_exe()?)?, &mut exe)?;
    exe.as_file()
        .set_permissions(fs::Permissions::from_mode(0o700))?;
    // The bundle signature binds its executable to Info.plist. The standalone
    // native host needs its own signature before we publish the copy.
    let exe = exe.into_temp_path();
    ensure!(
        Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--identifier", HOST])
            .arg(&exe)
            .status()?
            .success(),
        "Could not sign the browser helper"
    );
    exe.persist(root.join("helper"))?;
    let wrapper = root.join("bridge");
    write(
        &wrapper,
        br#"#!/bin/sh
export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
cd "$HOME" || exit 1
exec "$HOME/Library/Application Support/yt-download/helper" --native-host "$@"
"#,
        0o700,
    )?;
    let manifest = json!({"name":HOST,"path":wrapper,"description":"yt-download queue","type":"stdio","allowed_origins":[ORIGIN]});
    for browser in ["Google/Chrome", "BraveSoftware/Brave-Browser"] {
        let folder = support.join(browser).join("NativeMessagingHosts");
        fs::create_dir_all(&folder)?;
        write(
            &folder.join(format!("{HOST}.json")),
            &serde_json::to_vec(&manifest)?,
            0o600,
        )?;
    }
    Ok(dir)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    url: String,
    title: String,
    profile: Option<String>,
}
fn valid_profile(s: &str) -> bool {
    if matches!(s, "configured-jar" | "off") {
        return true;
    }
    let Some((browser, p)) = s.split_once(':') else {
        return false;
    };
    matches!(browser, "chrome" | "brave")
        && (p == "Default"
            || p.strip_prefix("Profile ").is_some_and(|n| {
                n.len() <= 5 && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
            }))
}
fn submit(request: Request, home: &Path) -> Result<Value> {
    let mut url = url::Url::parse(&request.url)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && request.url.len() < 8192,
        "Invalid URL"
    );
    url.set_fragment(None);
    ensure!(
        request.profile.as_deref().is_none_or(valid_profile),
        "Invalid profile"
    );
    let folder = home.join("Downloads");
    fs::create_dir_all(&folder)?;
    let name: String = request
        .title
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
        .take(45)
        .collect();
    let name = if name.trim().is_empty() {
        url.host_str().context("No host")?
    } else {
        name.trim()
    };
    let mut job = Download::new(url.as_str(), folder.join(format!("{name}.mkv")));
    job.browser = request.profile;
    let manager = Manager::open_default()?;
    let settings = Settings::load(&manager);
    let start = settings.start;
    job.format = default_format(&settings, None);
    job.paused = !start;
    let Some(id) = manager.enqueue_unique(job)? else {
        return Ok(json!({"status":"duplicate","message":"Already in the download queue."}));
    };
    if !start {
        return Ok(
            json!({"status":"queued","id":id,"message":format!("Added #{id}. Open the app to start it.")}),
        );
    }
    let launched = Command::new(std::env::current_exe()?)
        .arg("--drain")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .is_ok();
    Ok(
        json!({"status":"queued","id":id,"message":if launched{format!("Queued #{id} in Downloads.")}else{"Queued. Open the app to start it.".into()}}),
    )
}
pub fn home() -> Result<PathBuf> {
    Ok(std::env::var_os("HOME").context("Missing home")?.into())
}
pub fn serve(origin: Option<String>) -> Result<()> {
    ensure!(origin.as_deref() == Some(ORIGIN), "Unexpected extension");
    let mut input = std::io::stdin().lock();
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let n = u32::from_ne_bytes(header);
    ensure!(n <= 65536, "Message too large");
    let mut buf = vec![0; n as usize];
    input.read_exact(&mut buf)?;
    let reply = serde_json::from_slice(&buf)
        .ok()
        .and_then(|r| submit(r, &home().ok()?).ok())
        .unwrap_or_else(
            || json!({"status":"error","message":"Check the page, profile and Downloads folder."}),
        );
    let bytes = serde_json::to_vec(&reply)?;
    let mut out = std::io::stdout().lock();
    out.write_all(&(bytes.len() as u32).to_ne_bytes())?;
    out.write_all(&bytes)?;
    out.flush()?;
    Ok(())
}
