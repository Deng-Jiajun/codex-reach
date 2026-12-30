//! The WebSocket is strictly local. Let Windows handle framing, masking and the upgrade.
use anyhow::{Context, Result, ensure};
use std::{
    ffi::c_void,
    io,
    ptr::{null, null_mut},
};
use windows_sys::{Win32::Networking::WinHttp::*, core::w};

struct Handle(*mut c_void);

impl Handle {
    fn take(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: Each handle has one owner and is released after its children.
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

pub(super) struct Socket {
    ws: Handle,
    _connection: Handle,
    _session: Handle,
}

// SAFETY: WinHTTP supports one outstanding receive and one send concurrently.
// Only the reader calls receive; the writer serializes all sends.
unsafe impl Send for Socket {}
unsafe impl Sync for Socket {}

fn ok(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn check(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

impl Socket {
    pub(super) fn connect(port: u16) -> Result<Self> {
        ensure!(port != 0, "共享服务端口无效");
        // SAFETY: Handles remain live through the synchronous upgrade. Strings are
        // nul-terminated and buffers are borrowed only for the duration of a call.
        unsafe {
            let session = Handle::take(WinHttpOpen(
                w!("CodexReach"),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                null(),
                null(),
                0,
            ))?;
            ok(WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 5000))?;
            let connection = Handle::take(WinHttpConnect(session.0, w!("127.0.0.1"), port, 0))?;
            let request = Handle::take(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                w!("/"),
                null(),
                null(),
                null(),
                0,
            ))?;
            let flags = WINHTTP_DISABLE_REDIRECTS;
            ok(WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&flags as *const u32).cast(),
                size_of_val(&flags) as u32,
            ))?;
            ok(WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_UPGRADE_TO_WEB_SOCKET,
                null(),
                0,
            ))?;
            ok(WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0))?;
            ok(WinHttpReceiveResponse(request.0, null_mut()))?;
            let ws = Handle::take(WinHttpWebSocketCompleteUpgrade(request.0, 0))
                .context("无法连接共享 App Server")?;
            Ok(Self {
                ws,
                _connection: connection,
                _session: session,
            })
        }
    }

    pub(super) fn send(&self, bytes: &[u8]) -> io::Result<()> {
        // SAFETY: Synchronous send; the slice is alive until the call returns.
        unsafe {
            check(WinHttpWebSocketSend(
                self.ws.0,
                WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE,
                bytes.as_ptr().cast(),
                bytes
                    .len()
                    .try_into()
                    .map_err(|_| io::ErrorKind::InvalidInput)?,
            ))
        }
    }

    pub(super) fn receive(&self, buffer: &mut [u8]) -> Result<serde_json::Value> {
        let mut frame = Vec::new();
        loop {
            let (mut count, mut kind) = (0, 0);
            // SAFETY: The API receives the writable slice length and two live out-pointers.
            unsafe {
                check(WinHttpWebSocketReceive(
                    self.ws.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len().try_into()?,
                    &mut count,
                    &mut kind,
                ))?;
            }
            ensure!(
                matches!(
                    kind,
                    WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE
                        | WINHTTP_WEB_SOCKET_UTF8_FRAGMENT_BUFFER_TYPE
                ),
                "共享服务连接已关闭或数据格式不正确"
            );
            ensure!(
                frame.len() + count as usize <= 64 * 1024 * 1024,
                "共享服务响应超过 64 MiB"
            );
            frame.extend_from_slice(&buffer[..count as usize]);
            if kind == WINHTTP_WEB_SOCKET_UTF8_MESSAGE_BUFFER_TYPE {
                return Ok(serde_json::from_slice(&frame)?);
            }
        }
    }

    pub(super) fn shutdown(&self) {
        // SAFETY: The writer owns the send side. The receiver drains the close frame.
        unsafe {
            WinHttpWebSocketShutdown(self.ws.0, 1000, null(), 0);
        }
    }
}
