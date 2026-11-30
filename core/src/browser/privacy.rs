//! Managed Chrome uses the guest resolver and restricts WebRTC to proxied UDP.

use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::cdp::{Cdp, http_json, ws_url};
use crate::context::Context;
use crate::error::{Error, Result};
use crate::model::OperationState;
use crate::ops::{Lane, Operation, OperationManager, Step, StepCtx};
use crate::system::privileged;

const POLICY_DIR: &str = "/etc/opt/chrome/policies/managed";
const POLICY: &str = "/etc/opt/chrome/policies/managed/cabin-dns.json";
const CONTENT: &str =
    "{\"DnsOverHttpsMode\":\"off\",\"WebRtcIPHandlingPolicy\":\"disable_non_proxied_udp\"}\n";
const CHROME: &str = "/opt/google/chrome/chrome";

pub(crate) fn ensure_network_privacy(ctx: &Context, ops: &OperationManager) -> Result<()> {
    if !Path::new(CHROME).is_file() || policy_is_current() {
        return Ok(());
    }
    let record = ops.run(
        Operation::new("network.chrome_dns", "Apply Chrome DNS and WebRTC policies")
            .key("guest-chrome-dns")
            .lane(Lane::Environment)
            .step(ChromePrivacyPolicy {
                ctx: ctx.clone(),
                source: ctx.paths.data().join("network/chrome-dns.json"),
                backup: None,
                touched: false,
            }),
    )?;
    if record.state == OperationState::Succeeded {
        Ok(())
    } else {
        Err(Error::Unavailable(record.error.unwrap_or_else(|| {
            "Could not configure Chrome DNS and WebRTC protections".into()
        })))
    }
}

pub(crate) fn installed_network_privacy() -> (Option<bool>, Option<bool>) {
    if !Path::new(CHROME).is_file() {
        return (None, None);
    }
    let read_policy = |path| {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
    };
    let privacy = read_policy(POLICY);
    let profile = read_policy("/etc/opt/chrome/policies/managed/vmctl-fp.json");
    let policy = |key, expected| {
        Some(
            privacy
                .as_ref()
                .and_then(|value| value.get(key))
                .and_then(|value| value.as_str())
                == Some(expected)
                && profile
                    .as_ref()
                    .and_then(|value| value.get(key))
                    .is_none_or(|value| value.as_str() == Some(expected)),
        )
    };
    (
        policy("DnsOverHttpsMode", "off"),
        policy("WebRtcIPHandlingPolicy", "disable_non_proxied_udp"),
    )
}

/// Observe ICE candidates in a temporary page with no STUN or TURN server.
/// Return only whether a literal IP was exposed, never the candidate itself.
pub(super) fn webrtc_exposes_ip(port: u16) -> Option<bool> {
    const REQUEST: Duration = Duration::from_millis(750);
    let browser = http_json(port, "/json/version").ok()?;
    let mut cdp = Cdp::connect(ws_url(&browser).ok()?, REQUEST).ok()?;
    let target = cdp
        .call(
            "Target.createTarget",
            json!({"url": "about:blank", "background": true, "hidden": true}),
            None,
            REQUEST,
        )
        .ok()?;
    let target = target.get("targetId")?.as_str()?;
    let observed = (|| {
        let session = cdp
            .call(
                "Target.attachToTarget",
                json!({"targetId": target, "flatten": true}),
                None,
                REQUEST,
            )
            .ok()?;
        let session = session.get("sessionId")?.as_str()?;
        let result = cdp
            .call(
                "Runtime.evaluate",
                json!({
                    "returnByValue": true,
                    "awaitPromise": true,
                    "expression": r#"(async () => {
                if (typeof RTCPeerConnection !== 'function') return '';
                const peer = new RTCPeerConnection({iceServers: []});
                const completed = new Promise(resolve => {
                    peer.onicegatheringstatechange = () => {
                        if (peer.iceGatheringState === 'complete') resolve(true);
                    };
                    setTimeout(() => resolve(false), 1400);
                });
                try {
                    peer.createDataChannel('cabin-check');
                    await peer.setLocalDescription(await peer.createOffer());
                    if (peer.iceGatheringState !== 'complete' && !await completed) return null;
                    return peer.localDescription?.sdp ?? null;
                } finally {
                    peer.close();
                }
            })()"#,
                }),
                Some(session),
                Duration::from_secs(2),
            )
            .ok()?;
        result
            .pointer("/result/value")
            .and_then(Value::as_str)
            .map(has_literal_ice_address)
    })();
    let _ = cdp.call(
        "Target.closeTarget",
        json!({"targetId": target}),
        None,
        REQUEST,
    );
    observed
}

fn has_literal_ice_address(sdp: &str) -> bool {
    let exposed = |value: &str| value.parse::<IpAddr>().is_ok_and(|ip| !ip.is_unspecified());
    sdp.lines()
        .filter_map(|line| line.strip_prefix("a=candidate:"))
        .any(|candidate| {
            let mut fields = candidate.split_ascii_whitespace();
            let address = fields.nth(4);
            address.is_some_and(exposed)
                || (fields.any(|field| field == "raddr") && fields.next().is_some_and(exposed))
        })
}

#[cfg(test)]
mod tests {
    use super::has_literal_ice_address;

    #[test]
    fn detects_literal_addresses_and_accepts_mdns_names() {
        assert!(!has_literal_ice_address(
            "c=IN IP4 0.0.0.0\r\na=candidate:1 1 udp 123 host.local 41235 typ host\r\n"
        ));
        assert!(has_literal_ice_address(
            "a=candidate:1 1 udp 123 10.0.3.15 41235 typ host\r\n"
        ));
        assert!(has_literal_ice_address(
            "a=candidate:1 1 tcp 123 2001:db8::42 41235 typ host\r\n"
        ));
        assert!(has_literal_ice_address(
            "a=candidate:1 1 udp 123 relay.local 41235 typ relay raddr 10.0.3.15 rport 41236\r\n"
        ));
        assert!(!has_literal_ice_address(
            "a=candidate:1 1 udp 123 relay.local 41235 typ relay raddr 0.0.0.0 rport 0\r\n"
        ));
    }
}

fn policy_is_current() -> bool {
    fs::symlink_metadata(POLICY).is_ok_and(|meta| meta.file_type().is_file())
        && fs::read_to_string(POLICY).is_ok_and(|text| text == CONTENT)
}

struct ChromePrivacyPolicy {
    ctx: Context,
    source: PathBuf,
    backup: Option<PathBuf>,
    touched: bool,
}

impl ChromePrivacyPolicy {
    fn replace(&self, source: &Path) -> Result<()> {
        let run = |args| {
            self.ctx
                .system
                .check(&privileged(args).timeout(Duration::from_secs(5)))
        };
        let temporary = format!("{POLICY_DIR}/.cabin-dns-{}.tmp", uuid::Uuid::new_v4());
        run(vec!["install", "-d", "-m", "0755", POLICY_DIR])?;
        let source = source.to_string_lossy();
        let result = run(vec!["install", "-m", "0644", &source, &temporary])
            .and_then(|_| run(vec!["mv", "-fT", "--", &temporary, POLICY]));
        if result.is_err() {
            let _ = run(vec!["rm", "-f", "--", &temporary]);
        }
        result.map(|_| ())
    }
}

impl Step for ChromePrivacyPolicy {
    fn name(&self) -> String {
        "Set Chrome's managed DNS and WebRTC policies".into()
    }

    fn prepare(&mut self, _: &StepCtx<'_>) -> Result<()> {
        match fs::symlink_metadata(POLICY) {
            Ok(meta) if !meta.file_type().is_file() => {
                return Err(Error::invalid(
                    "The Chrome network policy is not a regular file",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        self.backup =
            crate::fsx::backup(Path::new(POLICY), &self.ctx.paths.backups().join("network"))?;
        crate::fsx::atomic_write(&self.source, CONTENT.as_bytes(), Some(0o600))
    }

    fn apply(&mut self, _: &StepCtx<'_>) -> Result<()> {
        self.touched = true;
        self.replace(&self.source)
    }

    fn verify(&mut self, _: &StepCtx<'_>) -> Result<()> {
        if policy_is_current() {
            Ok(())
        } else {
            Err(Error::Internal(
                "Could not verify the Chrome DNS and WebRTC policies".into(),
            ))
        }
    }

    fn rollback(&mut self, _: &StepCtx<'_>) -> Result<()> {
        if self.touched {
            if let Some(backup) = &self.backup {
                return self.replace(backup);
            }
            self.ctx
                .system
                .check(&privileged(["rm", "-f", "--", POLICY]).timeout(Duration::from_secs(5)))?;
        }
        Ok(())
    }
}
