//! Profile 名的**启动名校验**。
//!
//! 边界说清楚：本模块判断的是「能不能作为 `dsh <name>` 的第一段」（能不能**启动**），
//! 不是「能不能**新建**」。新建/删除有更严的规则（拒内置模板名、拒大写，避免
//! `MyDev` 与 `mydev` 指向同一目录却在列表里出现两条），那部分留在 P4。
//!
//! 这里只放纯函数、不碰文件系统、不碰 `AppHandle`，也**不要**在这里放
//! `launch_args_for`（构造 argv 是 `process.rs` 的职责，理由见该函数的注释：
//! `scripts/check-spawn-recursion.js` 按调用图找环，本模块必须保持叶子）。

/// 名字不能作为启动名的原因。按判据顺序即报错优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    /// 空或全空白
    Empty,
    /// 超过 `MAX_LEN`
    TooLong,
    /// 含路径分隔符、是 `.` / `..`、或 `node_modules`
    PathLike,
    /// `desktop`（CLI 保留给 Electron 应用）
    Reserved,
    /// 出现 `[A-Za-z0-9_-]` 之外的字符
    BadChar,
}

impl std::fmt::Display for NameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tag = match self {
            NameError::Empty => "empty",
            NameError::TooLong => "too long",
            NameError::PathLike => "looks like a path",
            NameError::Reserved => "reserved name",
            NameError::BadChar => "illegal characters",
        };
        write!(f, "{tag}")
    }
}

/// 名字的实用上限。DSH 自己对 profile 名没有长度限制，这个值只为菜单显示与日志阅读
/// 好读，不是协议约束。
pub const MAX_LEN: usize = 64;

/// 能否作为 `dsh <name>` 的启动名。判据顺序即报错优先级：
/// 空 → 过长 → 像路径 → 保留名 → 非法字符。
///
/// **大写是允许的**：Windows 文件系统不分大小写，`ByDev` 确实能被 `dsh` 启动，
/// 拒绝它只会把用户的合法 profile 挡在门外。但与保留名的比较必须大小写不敏感
/// —— CLI 的 `rejectElectronProfile` 用的是 `toLowerCase()`，实测 `Desktop` / `DESKTOP`
/// 同样被拒。
///
/// `node_modules` 归 `PathLike` 而不是 `BadChar`：DSH 的 `resolveProfileDir` 对它是
/// 硬拒绝（理由是 Node 的依赖查找会顺着这个目录走），归类要和它的语义对齐。
/// 中文/空格/分号等一律 `BadChar` —— 这个名字要进 argv 与日志。
pub fn validate_boot_name(name: &str) -> Result<(), NameError> {
    if name.trim().is_empty() {
        return Err(NameError::Empty);
    }
    if name.chars().count() > MAX_LEN {
        return Err(NameError::TooLong);
    }
    if name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
        || name.eq_ignore_ascii_case("node_modules")
    {
        return Err(NameError::PathLike);
    }
    if name.eq_ignore_ascii_case("desktop") {
        return Err(NameError::Reserved);
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(NameError::BadChar);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 保留名的大小写敏感性：CLI 比的是 `toLowerCase()`，这里必须一致，
    /// 否则 `Desktop` 能溜过启动器这侧、白跑一次必败命令。
    #[test]
    fn reserved_name_is_case_insensitive() {
        for n in ["desktop", "Desktop", "DESKTOP"] {
            assert_eq!(
                validate_boot_name(n),
                Err(NameError::Reserved),
                "{n} 应判为保留名"
            );
        }
    }

    #[test]
    fn empty_names_are_rejected() {
        for n in ["", "   ", "\t"] {
            assert_eq!(validate_boot_name(n), Err(NameError::Empty), "{n:?} 应判为空");
        }
    }

    #[test]
    fn path_like_names_are_rejected() {
        for n in ["a/b", "a\\b", ".", "..", "node_modules", "Node_Modules"] {
            assert_eq!(
                validate_boot_name(n),
                Err(NameError::PathLike),
                "{n} 应判为像路径"
            );
        }
    }

    #[test]
    fn non_ascii_or_special_chars_are_rejected() {
        for n in ["a b", "a;b", "桌面"] {
            assert_eq!(
                validate_boot_name(n),
                Err(NameError::BadChar),
                "{n} 应判为非法字符"
            );
        }
    }

    #[test]
    fn length_bound_is_exactly_max_len() {
        assert_eq!(validate_boot_name(&"a".repeat(65)), Err(NameError::TooLong));
        assert_eq!(validate_boot_name(&"a".repeat(64)), Ok(()));
    }

    #[test]
    fn ordinary_names_pass_including_uppercase() {
        for n in ["web", "dev", "my-profile_2", "ByDev"] {
            assert_eq!(validate_boot_name(n), Ok(()), "{n} 应可通过");
        }
    }

    #[test]
    fn display_tags_are_stable_for_logs() {
        assert_eq!(NameError::Empty.to_string(), "empty");
        assert_eq!(NameError::TooLong.to_string(), "too long");
        assert_eq!(NameError::PathLike.to_string(), "looks like a path");
        assert_eq!(NameError::Reserved.to_string(), "reserved name");
        assert_eq!(NameError::BadChar.to_string(), "illegal characters");
    }
}
