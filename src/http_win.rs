//! Minimal WinHTTP HTTPS client shared by the verified GitHub Release auto-updater
//! and the zero-knowledge E2E team sync client.
//! Automatic redirects are disabled so callers explicitly verify every redirect host.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

type R<T> = Result<T, String>;

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_LOCATION: u32 = 33;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

#[link(name = "winhttp")]
unsafe extern "system" {
    fn WinHttpOpen(
        agent: *const u16,
        access: u32,
        proxy: *const u16,
        bypass: *const u16,
        flags: u32,
    ) -> isize;
    fn WinHttpSetTimeouts(h: isize, resolve: i32, connect: i32, send: i32, recv: i32) -> i32;
    fn WinHttpConnect(session: isize, server: *const u16, port: u16, reserved: u32) -> isize;
    fn WinHttpOpenRequest(
        conn: isize,
        verb: *const u16,
        obj: *const u16,
        ver: *const u16,
        referer: *const u16,
        accept: *const *const u16,
        flags: u32,
    ) -> isize;
    fn WinHttpSetOption(h: isize, opt: u32, buf: *const c_void, len: u32) -> i32;
    fn WinHttpSendRequest(
        req: isize,
        hdrs: *const u16,
        hdr_len: u32,
        opt: *const c_void,
        opt_len: u32,
        total_len: u32,
        ctx: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(req: isize, reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        req: isize,
        level: u32,
        name: *const u16,
        buf: *mut c_void,
        buf_len: *mut u32,
        index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(req: isize, buf: *mut c_void, len: u32, read: *mut u32) -> i32;
    fn WinHttpCloseHandle(h: isize) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn os_error(context: &str) -> String {
    format!("{context}: {}", std::io::Error::last_os_error())
}

struct Http(isize);
impl Http {
    fn open(p: isize, context: &str) -> R<Self> {
        if p == 0 {
            Err(os_error(context))
        } else {
            Ok(Self(p))
        }
    }
}
impl Drop for Http {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

pub struct Response {
    pub status: u32,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

#[allow(clippy::too_many_arguments)]
pub fn request(
    agent: &str,
    method: &str,
    https: bool,
    host: &str,
    port: u16,
    path: &str,
    headers: &str,
    body_in: &[u8],
    limit: u64,
    timeout_ms: i32,
) -> R<Response> {
    let agent_w = wide(agent);
    let h = Http::open(
        unsafe {
            WinHttpOpen(
                agent_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                null(),
                null(),
                0,
            )
        },
        "WinHTTP session",
    )?;
    if unsafe { WinHttpSetTimeouts(h.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms.max(20_000)) }
        == 0
    {
        return Err(os_error("WinHTTP timeouts"));
    }
    let host_w = wide(host);
    let c = Http::open(
        unsafe { WinHttpConnect(h.0, host_w.as_ptr(), port, 0) },
        "HTTP connection",
    )?;
    let verb_w = wide(method);
    let path_w = wide(path);
    let flags = if https { WINHTTP_FLAG_SECURE } else { 0 };
    let req = Http::open(
        unsafe {
            WinHttpOpenRequest(
                c.0,
                verb_w.as_ptr(),
                path_w.as_ptr(),
                null(),
                null(),
                null(),
                flags,
            )
        },
        "HTTP request",
    )?;
    let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    if unsafe {
        WinHttpSetOption(
            req.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            (&raw const policy).cast(),
            4,
        )
    } == 0
    {
        return Err(os_error("Redirect policy"));
    }
    let header_w = wide(headers);
    let (hptr, hlen) = if headers.is_empty() {
        (null(), 0)
    } else {
        (header_w.as_ptr(), header_w.len().saturating_sub(1) as u32)
    };
    let (bptr, blen) = if body_in.is_empty() {
        (null(), 0)
    } else {
        (body_in.as_ptr().cast(), body_in.len() as u32)
    };
    if unsafe { WinHttpSendRequest(req.0, hptr, hlen, bptr, blen, blen, 0) } == 0
        || unsafe { WinHttpReceiveResponse(req.0, null_mut()) } == 0
    {
        return Err(os_error("HTTPS response"));
    }
    let mut status = 0u32;
    let mut len = 4u32;
    if unsafe {
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &raw mut len,
            null_mut(),
        )
    } == 0
    {
        return Err(os_error("HTTP status"));
    }
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        let mut loc = vec![0u16; 16_384];
        let mut bytes = (loc.len() * 2) as u32;
        if unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_LOCATION,
                null(),
                loc.as_mut_ptr().cast(),
                &raw mut bytes,
                null_mut(),
            )
        } == 0
        {
            return Err(os_error("HTTP redirect"));
        }
        let n = loc.iter().position(|&x| x == 0).unwrap_or(loc.len());
        return Ok(Response {
            status,
            location: Some(String::from_utf16(&loc[..n]).map_err(|_| "Invalid redirect")?),
            body: Vec::new(),
        });
    }
    let mut body = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let mut n = 0u32;
        if unsafe {
            WinHttpReadData(
                req.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &raw mut n,
            )
        } == 0
        {
            return Err(os_error("Reading HTTP body"));
        }
        if n == 0 {
            break;
        }
        if (body.len() as u64).saturating_add(u64::from(n)) > limit {
            return Err("Response exceeds allowed size".into());
        }
        body.extend_from_slice(&chunk[..n as usize]);
    }
    Ok(Response {
        status,
        location: None,
        body,
    })
}

/// Parses an `https://host[:port][/prefix]` (or `http://127.0.0.1[:port]` for local tests) URL.
pub fn parse_base_url(raw: &str) -> R<(bool, String, u16, String)> {
    let trimmed = raw.trim().trim_end_matches('/');
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("Relay URL must start with https://".into());
    };
    let (authority, prefix) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{}", p.trim_end_matches('/'))),
        None => (rest, String::new()),
    };
    if authority.is_empty() || authority.contains(['@', '\\', ' ', '\r', '\n']) {
        return Err("Invalid relay hostname".into());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => {
            let parsed = p.parse::<u16>().map_err(|_| "Invalid relay port")?;
            (h.to_owned(), parsed)
        }
        _ => (authority.to_owned(), if https { 443 } else { 80 }),
    };
    if !https && !matches!(host.as_str(), "127.0.0.1" | "localhost") {
        return Err("Remote relay servers must use HTTPS".into());
    }
    Ok((https, host, port, prefix))
}
