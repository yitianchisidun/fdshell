//! Only for connection setup. Never match server-supplied text or reuse
//! authentication hints after a query has started.
use super::{CREDENTIALS, LOGIN_TIMEOUT, PG_DATABASE_DENIED, TLS_FAILED, UNREACHABLE};
use std::io::ErrorKind;

pub(crate) const HANDSHAKE: &str = "数据库握手未完成，请检查服务类型、端口、TLS 设置和网络连接。";
pub(crate) const REJECTED: &str = "数据库拒绝连接，请检查来源地址、VPN 和服务器访问规则。";
pub(crate) const BUSY: &str = "数据库当前无法接受连接，请检查服务状态和连接数上限。";
pub(crate) const REQUIRE_TLS: &str = "服务器要求加密连接，请启用 TLS 并核对证书。";
pub(crate) const MYSQL_LOGIN: &str = "MySQL 拒绝登录，请检查账号、密码、来源地址和 TLS 要求。";

pub(super) fn sql_error(err: &sqlx::Error) -> &'static str {
    match err {
        sqlx::Error::Io(e) => match e.kind() {
            ErrorKind::TimedOut => LOGIN_TIMEOUT,
            ErrorKind::UnexpectedEof
            | ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::BrokenPipe
            | ErrorKind::InvalidData => HANDSHAKE,
            _ => UNREACHABLE,
        },
        sqlx::Error::Tls(_) => TLS_FAILED,
        sqlx::Error::Database(db) => match db.code().as_deref() {
            Some("3D000") => crate::catalog::DATABASE_NOT_FOUND,
            Some("42501") => PG_DATABASE_DENIED,
            Some("28P01") => CREDENTIALS,
            // pg_hba.conf can refuse a source address before checking a password.
            Some("28000" | "08004") => REJECTED,
            Some("53300" | "57P01" | "57P02" | "57P03") => BUSY,
            _ => HANDSHAKE,
        },
        _ => HANDSHAKE,
    }
}

pub(super) fn mysql_error(tls: bool, err: &sqlx::Error) -> &'static str {
    // SQLx has no typed subtype for this local configuration error.
    // Never display a server message, trust unverified keys or retry with weaker settings.
    if !tls
        && let sqlx::Error::Configuration(reason) = err
        && reason.to_string().starts_with("RSA auth backend disabled;")
    {
        return "MySQL 需要完整身份验证。请开启 TLS 并使用可信证书后重试。";
    }
    if let sqlx::Error::Database(db) = err
        && let Some(mysql) = db.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
    {
        return match mysql.number() {
            1044 | 1049 => crate::catalog::catalog_error(err),
            1040 | 1203 => BUSY,
            // Access denied may also indicate account host or TLS restrictions.
            1045 => MYSQL_LOGIN,
            1129 | 1130 => REJECTED,
            3159 => REQUIRE_TLS,
            _ => HANDSHAKE,
        };
    }
    sql_error(err)
}

#[cfg(test)]
mod tests;
