use crate::desktop::AppTools;
use anyhow::{Context, Result, ensure};
use std::{io, net::Ipv4Addr, str::FromStr};
use tokio::time::{Duration, sleep, timeout};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
    NetworkManagement::IpHelper::{GetTcpTable2, MIB_TCP_STATE_ESTAB, MIB_TCPROW2, MIB_TCPTABLE2},
};

// Electron may run its local App Server transport in a separate utility process.
// The launcher checks that this is the desktop it started or its direct child.
pub struct Endpoint {
    pub(super) port: u16,
    desktop: u32,
    transport: u32,
}

impl FromStr for Endpoint {
    type Err = anyhow::Error;

    fn from_str(input: &str) -> Result<Self> {
        let mut parts = input.split(':');
        let port = parts.next().unwrap_or_default().parse()?;
        let desktop = parts.next().unwrap_or_default().parse()?;
        let transport = parts.next().unwrap_or_default().parse()?;
        ensure!(
            parts.next().is_none() && port != 0 && desktop != 0 && transport != 0,
            "共享模式需要有效的本机端口和桌面进程"
        );
        Ok(Self {
            port,
            desktop,
            transport,
        })
    }
}

impl Endpoint {
    pub(super) async fn check_desktop(&self, tools: &AppTools) -> Result<()> {
        timeout(Duration::from_secs(30), async {
            loop {
                let (ready, pid) = tools.probe_window().await?;
                ensure!(
                    pid == Some(self.desktop) || pid == Some(self.transport),
                    "当前 Codex 工具管道与共享启动的桌面不匹配"
                );
                ensure!(self.attached()?, "桌面未连接指定的共享 App Server");
                if ready {
                    return Ok(());
                }
                sleep(Duration::from_millis(500)).await;
            }
        })
        .await
        .context("等待 Codex 桌面工具就绪超时，未能读取对话列表")?
    }

    fn matches(&self, row: &MIB_TCPROW2) -> bool {
        let local = u32::from_ne_bytes(Ipv4Addr::LOCALHOST.octets());
        row.dwState == MIB_TCP_STATE_ESTAB as u32
            && row.dwOwningPid == self.transport
            && row.dwLocalAddr == local
            && row.dwRemoteAddr == local
            && u16::from_be(row.dwRemotePort as u16) == self.port
    }

    // A working Reach socket alone is not proof the desktop is still attached.
    pub(super) fn attached(&self) -> io::Result<bool> {
        let mut buffer = vec![0u32; 1024];
        loop {
            let mut bytes = size_of_val(&buffer[..]) as u32;
            // SAFETY: the variable length Windows table has u32 alignment. The API
            // receives the whole allocation size in bytes and fills it synchronously.
            let result = unsafe { GetTcpTable2(buffer.as_mut_ptr().cast(), &mut bytes, 0) };
            match result {
                ERROR_INSUFFICIENT_BUFFER => buffer.resize((bytes as usize).div_ceil(4), 0),
                NO_ERROR => {
                    let count = buffer[0] as usize;
                    let offset = std::mem::offset_of!(MIB_TCPTABLE2, table);
                    if count > (size_of_val(&buffer[..]) - offset) / size_of::<MIB_TCPROW2>() {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    // SAFETY: length checked above, rows are aligned plain integer fields.
                    let rows = unsafe {
                        std::slice::from_raw_parts::<MIB_TCPROW2>(
                            buffer.as_ptr().byte_add(offset).cast(),
                            count,
                        )
                    };
                    return Ok(rows.iter().any(|r| self.matches(r)));
                }
                code => return Err(io::Error::from_raw_os_error(code as i32)),
            }
        }
    }
}
