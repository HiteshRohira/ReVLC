//! Which of the user's libVLC options a job needs: those it takes to reach
//! its source and read it. The rest (where to start, how fast, which filters)
//! are for watching, and would spoil the result.

/// How the network, discs and capture devices are read.
const PREFIXES: &[&str] = &[
    "http-", "ftp-", "ftps-", "sftp-", "smb-", "nfs-", "rtsp-", "rtp-", "srt-", "rist-", "udp-", "mms-", "mmsh-", "satip-", "gnutls-", "adaptive-",
    "dvd-", "dvdnav-", "dvdread-", "bluray-", "cdda-", "vcd-", "dvb-", "dshow-", "v4l2-", "avfoundation-", "avcapture-", "qtsound-", "screen-", "alsa-", "pulse-",
];
const NAMES: &[&str] = &["socks", "socks-user", "socks-pwd", "ipv4", "ipv6", "ipv4-timeout", "keystore", "dvd", "bluray", "vcd", "program", "programs", "ts-csa-ck", "ts-csa2-ck", "ts-csa-pkt"];
/// These share a prefix, but are about ReVLC's own streams.
const SERVER: &[&str] = &["http-host", "http-port", "http-cert", "http-key", "rtsp-host", "rtsp-port", "rtsp-timeout", "rtsp-session-timeout", "rtsp-throttle-users"];

/// Whether the option `name` is about reaching a source.
pub fn reaches(name: &str) -> bool {
    !SERVER.contains(&name) && (NAMES.contains(&name) || name.ends_with("-caching") && name != "sout-mux-caching" || PREFIXES.iter().any(|p| name.starts_with(p)))
}

/// Whether a job needs the media option `option` (":name=value"), given for
/// this one source: for a file libVLC can't recognise that's also its format.
pub fn needed(option: &str) -> bool {
    let name = option.trim_start_matches([':', '-']).split('=').next().unwrap_or_default();
    let name = name.strip_prefix("no-").unwrap_or(name);
    reaches(name) || name == "demux" || name.starts_with("rawvid-") || name.starts_with("rawaud-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_take_only_what_reads_the_source() {
        for o in [":http-referrer=https://example.com/a=b", ":no-http-reconnect", ":network-caching=3000", ":rtsp-tcp", ":smb-user=me", ":demux=h264"] {
            assert!(needed(o), "{o}");
        }
        for o in [":start-time=30", ":start-paused", ":rate=2", ":input-slave=a.mp3", ":no-video", ":sout=#std", ":sout-mux-caching=9", ":http-host=::1", ":video-filter=invert"] {
            assert!(!needed(o), "{o}");
        }
    }
}
