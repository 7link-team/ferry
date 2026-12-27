use anyhow::{Context, ensure};
use std::net::SocketAddr;
use tokio::{
    io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
};

const V3: u32 = 3 << 16;
const MAX_PACKET: usize = 8192;

pub(super) async fn startup(
    input: &mut (impl AsyncRead + Unpin),
) -> anyhow::Result<(Vec<u8>, String)> {
    let packet = packet(input).await?;
    let (version, parameters) = packet.split_at_checked(4).context("启动消息无效")?;
    ensure!(
        version == V3.to_be_bytes(),
        "只接受 PostgreSQL 复制启动消息"
    );
    let mut fields = parameters.split(|&byte| byte == 0);
    let mut user = None;
    let mut physical = false;
    loop {
        let key = fields.next().context("启动消息不完整")?;
        if key.is_empty() {
            ensure!(
                fields.next() == Some(&[][..]) && fields.next().is_none(),
                "启动消息无效"
            );
            break;
        }
        let value = fields.next().context("启动参数不完整")?;
        match key {
            b"user" => {
                ensure!(user.is_none(), "复制角色不明确");
                user = Some(std::str::from_utf8(value)?.to_owned());
            }
            b"replication" => {
                ensure!(
                    !physical && matches!(value, b"true" | b"on" | b"1"),
                    "只接受物理复制"
                );
                physical = true;
            }
            _ => {}
        }
    }
    ensure!(physical, "只接受物理复制");
    Ok((packet, user.context("缺少复制角色")?))
}

pub(super) async fn send_startup(
    output: &mut (impl AsyncWrite + Unpin),
    packet: &[u8],
) -> anyhow::Result<()> {
    output.write_u32((packet.len() + 4).try_into()?).await?;
    output.write_all(packet).await?;
    output.flush().await?;
    Ok(())
}

pub(super) async fn relay(
    mut member: impl AsyncRead + AsyncWrite + Unpin,
    primary: SocketAddr,
    role: &str,
    backup: bool,
) -> anyhow::Result<()> {
    let (_, user) = tokio::time::timeout(super::CONTROL, startup(&mut member)).await??;
    ensure!(user == role, "复制角色与成员的副本不符");
    let mut server = TcpStream::connect(primary).await.context("无法连接主库")?;
    server.set_nodelay(true)?;
    let mut fixed = V3.to_be_bytes().to_vec();
    let application = if backup {
        format!("backup_{role}")
    } else {
        role.to_owned()
    };
    fixed.extend(
        format!("user\0{role}\0replication\0true\0application_name\0{application}\0\0").as_bytes(),
    );
    send_startup(&mut server, &fixed).await?;
    let (mut input, mut output) = io::split(member);
    let (mut source, mut target) = server.split();
    let forward = async {
        loop {
            let kind = input.read_u8().await?;
            let body = packet(&mut input).await?;
            match kind {
                b'Q' => ensure!(query(&body, role), "此连接不允许该复制命令"),
                // SCRAM messages, standby feedback, CopyDone and Terminate.
                b'p' | b'd' => {}
                b'c' | b'X' if body.is_empty() => {}
                _ => anyhow::bail!("此连接只允许物理复制消息"),
            }
            target.write_u8(kind).await?;
            target.write_u32((body.len() + 4).try_into()?).await?;
            target.write_all(&body).await?;
            if kind == b'X' {
                return anyhow::Ok(());
            }
        }
    };
    tokio::select! {
        result = forward => result,
        result = io::copy(&mut source, &mut output) => result.map(drop).map_err(Into::into),
    }
}

async fn packet(input: &mut (impl AsyncRead + Unpin)) -> anyhow::Result<Vec<u8>> {
    let len = input.read_u32().await? as usize;
    ensure!((4..=MAX_PACKET).contains(&len), "复制消息长度无效");
    let mut body = vec![0; len - 4];
    input.read_exact(&mut body).await?;
    Ok(body)
}

pub(super) async fn feedback(
    input: &mut (impl AsyncRead + Unpin),
    output: &mut (impl AsyncWrite + Unpin),
    mut persist: impl FnMut(u64) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    loop {
        let kind = input.read_u8().await?;
        let body = packet(input).await?;
        if kind == b'd' && body.first() == Some(&b'r') {
            ensure!(body.len() == 34, "Invalid standby status update");
            let flushed = u64::from_be_bytes(body[9..17].try_into()?);
            // Acknowledge nothing PostgreSQL cannot prove after a receiver restart.
            persist(flushed)?;
        }
        output.write_u8(kind).await?;
        output.write_u32((body.len() + 4).try_into()?).await?;
        output.write_all(&body).await?;
    }
}

fn query(body: &[u8], role: &str) -> bool {
    let Some(text) = body
        .strip_suffix(&[0])
        .and_then(|body| std::str::from_utf8(body).ok())
    else {
        return false;
    };
    let words: Vec<_> = text.split_ascii_whitespace().collect();
    match words.as_slice() {
        ["IDENTIFY_SYSTEM"] => true,
        [
            "SHOW",
            "wal_segment_size" | "data_directory_mode" | "server_version_num",
        ] => true,
        ["TIMELINE_HISTORY", timeline] => number(timeline),
        ["START_REPLICATION", "SLOT", slot, rest @ ..] => {
            let slot = slot
                .strip_prefix('"')
                .and_then(|slot| slot.strip_suffix('"'))
                .unwrap_or(slot);
            let rest = rest.strip_prefix(&["PHYSICAL"]).unwrap_or(rest);
            slot == role
                && match rest {
                    [lsn] => position(lsn),
                    [lsn, "TIMELINE", timeline] => position(lsn) && number(timeline),
                    _ => false,
                }
        }
        _ => backup(text),
    }
}

fn number(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit())
}

fn position(word: &str) -> bool {
    word.split_once('/').is_some_and(|(high, low)| {
        [high, low]
            .into_iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

fn backup(text: &str) -> bool {
    let Some(options) = text
        .strip_prefix("BASE_BACKUP")
        .and_then(|text| text.trim().strip_prefix('('))
        .and_then(|text| text.strip_suffix(')'))
    else {
        return false;
    };
    options.split(',').all(|option| {
        let words: Vec<_> = option.split_ascii_whitespace().collect();
        matches!(
            words.as_slice(),
            ["LABEL", "'ferry'"]
                | ["TARGET", "'client'" | "client"]
                | ["WAIT", "0" | "false"]
                | ["MANIFEST", "'yes'" | "yes"]
                | ["MANIFEST_CHECKSUMS", "'CRC32C'"]
                | ["PROGRESS" | "TABLESPACE_MAP"]
                | ["PROGRESS" | "TABLESPACE_MAP", "0" | "1"]
                | ["CHECKPOINT", "'spread'"]
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn standby_feedback_is_durable_before_any_bytes_are_forwarded() {
        let (mut standby, mut receiver) = io::duplex(64);
        let (mut sender, mut primary) = io::duplex(64);
        let mut status = [0; 34];
        status[0] = b'r';
        status[9..17].copy_from_slice(&42_u64.to_be_bytes());
        standby.write_u8(b'd').await.unwrap();
        standby.write_u32(38).await.unwrap();
        standby.write_all(&status).await.unwrap();
        assert!(
            feedback(&mut receiver, &mut sender, |lsn| {
                assert_eq!(lsn, 42);
                anyhow::bail!("durable receipt write failed")
            })
            .await
            .is_err()
        );
        drop(sender);
        assert!(primary.read_u8().await.is_err());
    }

    #[test]
    fn permits_only_backup_and_replication_using_the_granted_slot() {
        let permits = |text| query(text, "r_copy");
        assert!(permits(b"IDENTIFY_SYSTEM\0"));
        assert!(permits(
            b"START_REPLICATION SLOT \"r_copy\" 0/223 TIMELINE 1\0"
        ));
        assert!(permits(
            b"BASE_BACKUP (LABEL 'ferry', WAIT 0, MANIFEST 'yes', TARGET 'client')\0"
        ));
        assert!(!permits(b"START_REPLICATION SLOT r_other 0/223\0"));
        assert!(!permits(
            b"BASE_BACKUP (TARGET 'server', TARGET_DETAIL '/tmp/path')\0"
        ));
        assert!(!permits(
            b"BASE_BACKUP (TARGET 'client'); CREATE_REPLICATION_SLOT other PHYSICAL\0"
        ));
        assert!(!permits(b"SELECT 1\0"));
    }
}
