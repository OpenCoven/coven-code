//! The `computer` tool's remote backend: a Mac on the owner's tailnet,
//! reached over macOS Screen Sharing (VNC).
//!
//! It is chosen by environment, which Coven sets for a familiar that names a
//! remote screen:
//!
//! - `COVEN_REMOTE_SCREEN_URL`: `vnc://host[:port]`, port 5900 by default.
//! - `COVEN_REMOTE_SCREEN_USER`: the Mac account to sign in as.
//! - `COVEN_REMOTE_SCREEN_KEYCHAIN_SERVICE`: the OS keychain service whose
//!   item for that account holds the password. The password is never read
//!   from the environment, the command line or a file.
//!
//! With no URL set, the tool keeps its local behavior.
//!
//! Coordinates the model sends are in the pixels of the last screenshot,
//! which is the remote screen scaled to fit the API's limits; they are mapped
//! back to the remote screen here.

mod keys;
mod policy;
mod rfb;

use std::time::Duration;

use base64::Engine as _;
use once_cell::sync::Lazy;
use tokio::net::TcpStream;

use crate::computer_use::{
    ComputerUseInput, ToolImage, JPEG_QUALITY, MAX_SCREENSHOT_HEIGHT, MAX_SCREENSHOT_WIDTH,
};
use crate::ToolResult;
use keys::KeyStroke;
use policy::RoutePolicy;
use rfb::{Credentials, Session};

pub const URL_VAR: &str = "COVEN_REMOTE_SCREEN_URL";
pub const USER_VAR: &str = "COVEN_REMOTE_SCREEN_USER";
pub const KEYCHAIN_SERVICE_VAR: &str = "COVEN_REMOTE_SCREEN_KEYCHAIN_SERVICE";

const DEFAULT_PORT: u16 = 5900;
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(30);
/// Pause between pointer events, so the Mac sees motion and separate clicks.
const POINTER_PAUSE: Duration = Duration::from_millis(12);
/// Intermediate pointer positions in a drag.
const DRAG_STEPS: u16 = 8;
const MAX_SCROLL: u32 = 100;

const BUTTON_LEFT: u8 = 1;
const BUTTON_RIGHT: u8 = 4;
const SCROLL_UP: u8 = 8;
const SCROLL_DOWN: u8 = 16;
const SCROLL_LEFT: u8 = 32;
const SCROLL_RIGHT: u8 = 64;

/// Whether a remote screen is configured for this process.
pub fn configured() -> bool {
    std::env::var_os(URL_VAR).is_some_and(|value| !value.is_empty())
}

/// Where the remote screen is and who to sign in as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    host: String,
    port: u16,
    user: String,
    keychain_service: String,
}

/// Reads the target from `lookup` (the environment, in production).
pub(crate) fn target_from(lookup: impl Fn(&str) -> Option<String>) -> Result<Target, String> {
    let address = lookup(URL_VAR)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{URL_VAR} is not set, so there is no remote screen to work on."))?;
    let (host, port) = parse_address(&address)?;
    let user = lookup(USER_VAR)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            format!("{USER_VAR} is not set. Name the Mac account the familiar signs in as.")
        })?;
    let keychain_service = lookup(KEYCHAIN_SERVICE_VAR)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            format!(
                "{KEYCHAIN_SERVICE_VAR} is not set. Name the keychain service that holds the Mac's password."
            )
        })?;
    Ok(Target {
        host,
        port,
        user,
        keychain_service,
    })
}

/// `vnc://host[:port]` with nothing else: no user name, password, path,
/// query or fragment. Messages never repeat the address.
fn parse_address(address: &str) -> Result<(String, u16), String> {
    let url = url::Url::parse(address.trim()).map_err(|_| {
        format!("{URL_VAR} must be a vnc:// address, such as vnc://studio-mac.example.ts.net.")
    })?;
    if url.scheme() != "vnc" {
        return Err(format!("{URL_VAR} must start with vnc://."));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!(
            "Remove the user name and password from {URL_VAR}; the password belongs in the keychain."
        ));
    }
    if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
        return Err(format!(
            "{URL_VAR} must be only vnc://host or vnc://host:port."
        ));
    }
    let host = match url.host() {
        Some(url::Host::Domain(domain)) if !domain.is_empty() => domain.to_string(),
        Some(url::Host::Ipv4(ip)) => ip.to_string(),
        Some(url::Host::Ipv6(ip)) => ip.to_string(),
        _ => return Err(format!("{URL_VAR} needs a host.")),
    };
    Ok((host, url.port().unwrap_or(DEFAULT_PORT)))
}

fn read_password(target: &Target) -> Result<String, String> {
    let entry = keyring::Entry::new(&target.keychain_service, &target.user).map_err(|_| {
        "Could not open the keychain item for the remote screen's password.".to_string()
    })?;
    entry.get_password().map_err(|error| match error {
        keyring::Error::NoEntry => format!(
            "The keychain has no password for account \"{}\" under service \"{}\". Add the Mac's password there.",
            target.user, target.keychain_service
        ),
        _ => "Could not read the remote screen's password from the keychain.".to_string(),
    })
}

fn os_random(buffer: &mut [u8]) -> Result<(), String> {
    getrandom::fill(buffer).map_err(|_| "Could not get random bytes for the sign-in.".to_string())
}

// ---------------------------------------------------------------------------
// Coordinates
// ---------------------------------------------------------------------------

/// The size of a screenshot of a `width` x `height` screen: the screen
/// scaled down, keeping its proportions, to fit the API's limits.
pub(crate) fn screenshot_size(width: usize, height: usize) -> (u32, u32) {
    let scale = (f64::from(MAX_SCREENSHOT_WIDTH) / width as f64)
        .min(f64::from(MAX_SCREENSHOT_HEIGHT) / height as f64)
        .min(1.0);
    if scale >= 1.0 {
        return (width as u32, height as u32);
    }
    (
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    )
}

/// A screenshot coordinate on the remote screen: the remote pixel under the
/// centre of the screenshot pixel. Exact when nothing was scaled.
pub(crate) fn to_remote(value: i32, shot: u32, remote: usize, axis: &str) -> Result<u16, String> {
    if value < 0 || value as u32 >= shot {
        return Err(format!(
            "The {axis} coordinate {value} is outside the screenshot (0 to {}).",
            shot.saturating_sub(1)
        ));
    }
    let mapped = ((2 * value as u64 + 1) * remote as u64) / (2 * u64::from(shot));
    Ok(mapped as u16)
}

/// A remote pixel in screenshot coordinates: the inverse of [`to_remote`].
pub(crate) fn to_shot(value: u16, remote: usize, shot: u32) -> u32 {
    (((2 * u64::from(value) + 1) * u64::from(shot)) / (2 * remote as u64)) as u32
}

// ---------------------------------------------------------------------------
// Plans
// ---------------------------------------------------------------------------

/// What one action will send, worked out before anything is sent, so a bad
/// argument never leaves a button or key held down.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Plan {
    Screenshot,
    Cursor,
    Pointer {
        events: Vec<(u8, u16, u16)>,
        summary: String,
    },
    Keys {
        strokes: Vec<KeyStroke>,
        summary: String,
    },
}

fn required(value: Option<[i32; 2]>, action: &str, field: &str) -> Result<[i32; 2], String> {
    value.ok_or_else(|| format!("{action} requires '{field}' field"))
}

pub(crate) fn plan(params: &ComputerUseInput, width: usize, height: usize) -> Result<Plan, String> {
    let (shot_width, shot_height) = screenshot_size(width, height);
    let point = |[x, y]: [i32; 2]| -> Result<(u16, u16), String> {
        Ok((
            to_remote(x, shot_width, width, "x")?,
            to_remote(y, shot_height, height, "y")?,
        ))
    };
    let click = |buttons: u8, count: usize, name: &str| -> Result<Plan, String> {
        let at = required(params.coordinate, &params.action, "coordinate")?;
        let (x, y) = point(at)?;
        let mut events = vec![(0, x, y)];
        for _ in 0..count {
            events.push((buttons, x, y));
            events.push((0, x, y));
        }
        Ok(Plan::Pointer {
            events,
            summary: format!("{name} at ({}, {}) on the remote screen.", at[0], at[1]),
        })
    };
    match params.action.as_str() {
        "screenshot" => Ok(Plan::Screenshot),
        "get_cursor_position" => Ok(Plan::Cursor),
        "mouse_move" => {
            let at = required(params.coordinate, "mouse_move", "coordinate")?;
            let (x, y) = point(at)?;
            Ok(Plan::Pointer {
                events: vec![(0, x, y)],
                summary: format!(
                    "Moved the pointer to ({}, {}) on the remote screen.",
                    at[0], at[1]
                ),
            })
        }
        "left_click" => click(BUTTON_LEFT, 1, "Left-clicked"),
        "right_click" => click(BUTTON_RIGHT, 1, "Right-clicked"),
        "double_click" => click(BUTTON_LEFT, 2, "Double-clicked"),
        "left_click_drag" => {
            let start = required(
                params.start_coordinate,
                "left_click_drag",
                "start_coordinate",
            )?;
            let end = required(params.end_coordinate, "left_click_drag", "end_coordinate")?;
            let (sx, sy) = point(start)?;
            let (ex, ey) = point(end)?;
            let mut events = vec![(0, sx, sy), (BUTTON_LEFT, sx, sy)];
            for step in 1..DRAG_STEPS {
                let along = |from: u16, to: u16| -> u16 {
                    let from = i64::from(from);
                    let to = i64::from(to);
                    (from + (to - from) * i64::from(step) / i64::from(DRAG_STEPS)) as u16
                };
                events.push((BUTTON_LEFT, along(sx, ex), along(sy, ey)));
            }
            events.push((BUTTON_LEFT, ex, ey));
            events.push((0, ex, ey));
            Ok(Plan::Pointer {
                events,
                summary: format!(
                    "Dragged from ({}, {}) to ({}, {}) on the remote screen.",
                    start[0], start[1], end[0], end[1]
                ),
            })
        }
        "scroll" => {
            let at = required(params.coordinate, "scroll", "coordinate")?;
            let (x, y) = point(at)?;
            let direction = params
                .direction
                .as_deref()
                .ok_or_else(|| "scroll requires 'direction' field".to_string())?;
            let button = match direction {
                "up" => SCROLL_UP,
                "down" => SCROLL_DOWN,
                "left" => SCROLL_LEFT,
                "right" => SCROLL_RIGHT,
                other => {
                    return Err(format!(
                        "scroll: unknown direction '{other}'. Use up/down/left/right"
                    ))
                }
            };
            let amount = params.amount.unwrap_or(3);
            if amount == 0 || amount > MAX_SCROLL {
                return Err(format!("scroll: amount must be 1 to {MAX_SCROLL}."));
            }
            let mut events = vec![(0, x, y)];
            for _ in 0..amount {
                events.push((button, x, y));
                events.push((0, x, y));
            }
            Ok(Plan::Pointer {
                events,
                summary: format!(
                    "Scrolled {direction} by {amount} at ({}, {}) on the remote screen.",
                    at[0], at[1]
                ),
            })
        }
        "type_text" => {
            let text = params
                .text
                .as_deref()
                .ok_or_else(|| "type_text requires 'text' field".to_string())?;
            Ok(Plan::Keys {
                strokes: keys::text_strokes(text)?,
                summary: format!(
                    "Typed {} characters on the remote screen.",
                    text.chars().count()
                ),
            })
        }
        "key" => {
            let sequence = params
                .text
                .as_deref()
                .ok_or_else(|| "key requires 'text' field with key sequence".to_string())?;
            Ok(Plan::Keys {
                strokes: keys::key_sequence(sequence)?,
                summary: format!("Pressed key: {sequence} on the remote screen."),
            })
        }
        other => Err(format!(
            "Unknown action '{other}'. Valid actions: screenshot, mouse_move, left_click, \
             right_click, double_click, left_click_drag, type_text, key, scroll, \
             get_cursor_position"
        )),
    }
}

// ---------------------------------------------------------------------------
// Performing a plan
// ---------------------------------------------------------------------------

/// A JPEG of the screen at [`screenshot_size`], from B, G, R, unused pixels.
pub(crate) fn encode_screenshot(
    pixels: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>, String> {
    let rgb: Vec<u8> = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|[blue, green, red, _]| [*red, *green, *blue])
        .collect();
    let image = image::RgbImage::from_raw(width as u32, height as u32, rgb)
        .ok_or_else(|| "The remote screen's picture is incomplete.".to_string())?;
    let (shot_width, shot_height) = screenshot_size(width, height);
    let image = if (shot_width, shot_height) == (width as u32, height as u32) {
        image
    } else {
        image::imageops::resize(
            &image,
            shot_width,
            shot_height,
            image::imageops::FilterType::Triangle,
        )
    };
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode_image(&image)
        .map_err(|_| "Could not encode the remote screenshot.".to_string())?;
    Ok(jpeg)
}

pub(crate) async fn perform<S>(session: &mut Session<S>, plan: Plan) -> Result<ToolResult, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    match plan {
        Plan::Screenshot => {
            session.refresh().await?;
            let (width, height) = session.size();
            let jpeg = encode_screenshot(session.pixels(), width, height)?;
            let (shot_width, shot_height) = screenshot_size(width, height);
            let text = format!(
                "Screenshot of the remote screen \"{}\": the screen is {width}x{height}, shown at {shot_width}x{shot_height}. Give coordinates in this screenshot's pixels.",
                session.name()
            );
            let image = ToolImage {
                media_type: "image/jpeg".to_string(),
                data: base64::engine::general_purpose::STANDARD.encode(&jpeg),
            };
            Ok(ToolResult::success(text).with_metadata(image.into_metadata()))
        }
        Plan::Cursor => {
            let (width, height) = session.size();
            let (shot_width, shot_height) = screenshot_size(width, height);
            Ok(ToolResult::success(match session.pointer() {
                Some((x, y)) => format!(
                    "Cursor position: {{\"x\": {}, \"y\": {}}} (the last position sent; VNC cannot read the remote cursor).",
                    to_shot(x, width, shot_width),
                    to_shot(y, height, shot_height)
                ),
                None => "The pointer has not been moved on the remote screen yet.".to_string(),
            }))
        }
        Plan::Pointer { events, summary } => {
            for (index, (buttons, x, y)) in events.into_iter().enumerate() {
                if index > 0 {
                    tokio::time::sleep(POINTER_PAUSE).await;
                }
                session.send_pointer(buttons, x, y).await?;
            }
            Ok(ToolResult::success(summary))
        }
        Plan::Keys { strokes, summary } => {
            let mut message = Vec::with_capacity(strokes.len() * 8);
            for (down, keysym) in strokes {
                message.extend_from_slice(&rfb::key_event(down, keysym));
            }
            session.send(&message).await?;
            Ok(ToolResult::success(summary))
        }
    }
}

// ---------------------------------------------------------------------------
// The shared connection
// ---------------------------------------------------------------------------

struct Live {
    target: Target,
    session: Session<TcpStream>,
}

/// One connection per process, kept between actions and replaced when the
/// target changes or the connection fails.
static LIVE: Lazy<tokio::sync::Mutex<Option<Live>>> = Lazy::new(|| tokio::sync::Mutex::new(None));

async fn open(target: &Target) -> Result<Session<TcpStream>, String> {
    let password = {
        let target = target.clone();
        tokio::task::spawn_blocking(move || read_password(&target))
            .await
            .map_err(|_| {
                "Could not read the remote screen's password from the keychain.".to_string()
            })??
    };
    let credentials = Credentials {
        user: target.user.clone(),
        password,
    };
    let stream = policy::connect(&target.host, target.port, RoutePolicy::TAILSCALE).await?;
    let mut random = os_random;
    tokio::time::timeout(
        SIGN_IN_TIMEOUT,
        Session::handshake(stream, &credentials, &mut random),
    )
    .await
    .map_err(|_| "Signing in to the remote screen took too long.".to_string())?
}

/// Runs one `computer` action on the configured remote screen.
pub(crate) async fn execute(params: &ComputerUseInput) -> ToolResult {
    let target = match target_from(|name| std::env::var(name).ok()) {
        Ok(target) => target,
        Err(problem) => return ToolResult::error(problem),
    };
    let mut live = LIVE.lock().await;
    if live
        .as_ref()
        .is_some_and(|current| current.target != target)
    {
        *live = None;
    }
    let current = match live.as_mut() {
        Some(current) => current,
        None => match open(&target).await {
            Ok(session) => live.insert(Live { target, session }),
            Err(problem) => return ToolResult::error(problem),
        },
    };
    if let Err(problem) = current.session.drain_ready().await {
        *live = None;
        return ToolResult::error(format!("{problem} The next action reconnects."));
    }
    let (width, height) = current.session.size();
    let plan = match plan(params, width, height) {
        Ok(plan) => plan,
        Err(problem) => return ToolResult::error(problem),
    };
    match perform(&mut current.session, plan).await {
        Ok(result) => result,
        Err(problem) => {
            *live = None;
            ToolResult::error(format!(
                "{problem} The next action reconnects; take a screenshot to see where things stand."
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rfb::tests::{connect_to, raw_rect, update, Script};
    use serde_json::json;
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn input(value: serde_json::Value) -> ComputerUseInput {
        serde_json::from_value(value).unwrap()
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn target_reads_the_three_variables() {
        let target = target_from(env(&[
            (URL_VAR, "vnc://studio-mac.example.ts.net"),
            (USER_VAR, "familiar"),
            (KEYCHAIN_SERVICE_VAR, "coven.remote-screen.astra"),
        ]))
        .unwrap();
        assert_eq!(target.host, "studio-mac.example.ts.net");
        assert_eq!(target.port, 5900);
        assert_eq!(target.user, "familiar");
        assert_eq!(target.keychain_service, "coven.remote-screen.astra");

        let target = target_from(env(&[
            (URL_VAR, "vnc://[fd7a:115c:a1e0::5]:5901"),
            (USER_VAR, "familiar"),
            (KEYCHAIN_SERVICE_VAR, "svc"),
        ]))
        .unwrap();
        assert_eq!(target.host, "fd7a:115c:a1e0::5");
        assert_eq!(target.port, 5901);
    }

    #[test]
    fn bad_addresses_are_refused_without_echoing_them() {
        for address in [
            "wss://host/websockify",
            "vnc://me:secret-token@host",
            "vnc://host/path",
            "vnc://host?token=secret-token",
            "host:5900",
        ] {
            let error = parse_address(address).unwrap_err();
            assert!(!error.contains("secret-token"), "{error}");
            assert!(!error.contains("websockify"), "{error}");
        }
        assert!(target_from(env(&[(URL_VAR, "vnc://host")])).is_err());
        assert!(target_from(env(&[(URL_VAR, "vnc://host"), (USER_VAR, "u")])).is_err());
        assert!(target_from(env(&[])).is_err());
    }

    #[test]
    fn screenshots_fit_the_limits_and_keep_proportions() {
        assert_eq!(screenshot_size(1280, 720), (1280, 720));
        // The height limit binds first: 768 / 1440 < 1366 / 2560.
        assert_eq!(screenshot_size(2560, 1440), (1365, 768));
        assert_eq!(screenshot_size(1920, 1200), (1229, 768));
        assert_eq!(screenshot_size(5120, 2880), (1365, 768));
        assert_eq!(screenshot_size(3440, 1440), (1366, 572));
    }

    #[test]
    fn coordinates_map_back_exactly() {
        // Unscaled: identity.
        for x in [0, 1, 639, 1279] {
            assert_eq!(to_remote(x, 1280, 1280, "x").unwrap(), x as u16);
        }
        // Scaled: corners land on the corners, and every screenshot pixel
        // maps to a remote pixel that maps back to it.
        for (remote, shot) in [(2560usize, 1366u32), (1440, 768), (5120, 1366), (1201, 768)] {
            let first = to_remote(0, shot, remote, "x").unwrap() as usize;
            assert!(first < remote.div_ceil(shot as usize));
            let last = to_remote(shot as i32 - 1, shot, remote, "x").unwrap() as usize;
            assert!(last < remote && last >= remote - remote.div_ceil(shot as usize));
            for value in 0..shot {
                let mapped = to_remote(value as i32, shot, remote, "x").unwrap();
                assert!((mapped as usize) < remote);
                assert_eq!(to_shot(mapped, remote, shot), value);
            }
        }
        assert!(to_remote(-1, 100, 100, "x").is_err());
        assert!(to_remote(100, 100, 100, "y").is_err());
    }

    #[test]
    fn plans_are_exact_and_refuse_bad_arguments_before_sending() {
        let click = plan(
            &input(json!({"action": "left_click", "coordinate": [10, 20]})),
            1280,
            720,
        )
        .unwrap();
        assert_eq!(
            click,
            Plan::Pointer {
                events: vec![(0, 10, 20), (1, 10, 20), (0, 10, 20)],
                summary: "Left-clicked at (10, 20) on the remote screen.".to_string(),
            }
        );
        let Plan::Pointer { events, .. } = plan(
            &input(json!({"action": "double_click", "coordinate": [1, 2]})),
            100,
            100,
        )
        .unwrap() else {
            panic!("not a pointer plan")
        };
        assert_eq!(
            events,
            vec![(0, 1, 2), (1, 1, 2), (0, 1, 2), (1, 1, 2), (0, 1, 2)]
        );
        let Plan::Pointer { events, .. } = plan(
            &input(
                json!({"action": "scroll", "coordinate": [5, 5], "direction": "down", "amount": 2}),
            ),
            100,
            100,
        )
        .unwrap() else {
            panic!("not a pointer plan")
        };
        assert_eq!(
            events,
            vec![(0, 5, 5), (16, 5, 5), (0, 5, 5), (16, 5, 5), (0, 5, 5)]
        );
        let Plan::Pointer { events, .. } = plan(
            &input(json!({"action": "left_click_drag", "start_coordinate": [0, 0], "end_coordinate": [80, 40]})),
            100,
            100,
        )
        .unwrap() else {
            panic!("not a pointer plan")
        };
        assert_eq!(events.first(), Some(&(0, 0, 0)));
        assert_eq!(events[1], (1, 0, 0));
        assert_eq!(events[events.len() - 2], (1, 80, 40));
        assert_eq!(events.last(), Some(&(0, 80, 40)));
        assert!(events[1..events.len() - 1].iter().all(|(b, _, _)| *b == 1));

        // On a scaled screen the click lands on the matching remote pixel.
        let Plan::Pointer { events, .. } = plan(
            &input(json!({"action": "left_click", "coordinate": [683, 384]})),
            2560,
            1440,
        )
        .unwrap() else {
            panic!("not a pointer plan")
        };
        // The centre of pixel 683 of 1365 is pixel 1281 of 2560; 384 of 768 is
        // pixel 720 of 1440.
        assert_eq!(events[0], (0, 1281, 720));

        for bad in [
            json!({"action": "left_click"}),
            json!({"action": "left_click", "coordinate": [100, 0]}),
            json!({"action": "scroll", "coordinate": [0, 0], "direction": "sideways"}),
            json!({"action": "scroll", "coordinate": [0, 0], "direction": "up", "amount": 1000}),
            json!({"action": "type_text", "text": "\u{7}"}),
            json!({"action": "key", "text": "cmd+nope"}),
            json!({"action": "teleport"}),
        ] {
            assert!(plan(&input(bad.clone()), 100, 100).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn pointer_and_key_plans_reach_the_server_byte_for_byte() {
        let (session, server) = connect_to(Script::default()).await;
        let mut session = session.unwrap();
        let mut seen = server.await.unwrap().unwrap();

        let click = plan(
            &input(json!({"action": "right_click", "coordinate": [3, 1]})),
            4,
            2,
        )
        .unwrap();
        perform(&mut session, click).await.unwrap();
        let mut bytes = [0u8; 18];
        seen.stream.read_exact(&mut bytes).await.unwrap();
        assert_eq!(
            bytes,
            [5, 0, 0, 3, 0, 1, 5, 4, 0, 3, 0, 1, 5, 0, 0, 3, 0, 1]
        );

        let chord = plan(&input(json!({"action": "key", "text": "cmd+c"})), 4, 2).unwrap();
        perform(&mut session, chord).await.unwrap();
        let mut bytes = [0u8; 32];
        seen.stream.read_exact(&mut bytes).await.unwrap();
        assert_eq!(
            bytes,
            [
                4, 1, 0, 0, 0, 0, 0xff, 0xed, // Command down
                4, 1, 0, 0, 0, 0, 0, 0x63, // c down
                4, 0, 0, 0, 0, 0, 0, 0x63, // c up
                4, 0, 0, 0, 0, 0, 0xff, 0xed, // Command up
            ]
        );

        let cursor = perform(&mut session, Plan::Cursor).await.unwrap();
        assert!(
            cursor.content.contains("\"x\": 3, \"y\": 1"),
            "{}",
            cursor.content
        );
    }

    #[tokio::test]
    async fn a_screenshot_carries_the_picture_as_an_image() {
        let (session, server) = connect_to(Script::default()).await;
        let mut session = session.unwrap();
        let mut seen = server.await.unwrap().unwrap();
        let serve = tokio::spawn(async move {
            let mut request = [0u8; 10];
            seen.stream.read_exact(&mut request).await.unwrap();
            seen.stream
                .write_all(&update(&[raw_rect(0, 0, 4, 2)]))
                .await
                .unwrap();
            seen
        });
        let result = perform(&mut session, Plan::Screenshot).await.unwrap();
        serve.await.unwrap();
        assert!(!result.is_error);
        assert!(result.content.contains("4x2"), "{}", result.content);
        assert!(!result.content.contains("base64"), "{}", result.content);
        let image: ToolImage = serde_json::from_value(result.metadata.unwrap()).unwrap();
        assert_eq!(image.media_type, "image/jpeg");
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(image.data)
            .unwrap();
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (4, 2));
    }

    #[test]
    fn screenshots_are_scaled_jpegs() {
        let pixels = vec![128u8; 2560 * 1440 * 4];
        let jpeg = encode_screenshot(&pixels, 2560, 1440).unwrap();
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1365, 768));
    }
}
