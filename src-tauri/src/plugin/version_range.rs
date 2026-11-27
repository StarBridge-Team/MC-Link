//! 语义化版本与 `hostRange` 匹配。
//!
//! Node Host 轨道的清单用 `hostRange` 声明"我这枚插件能在哪些核心版本上跑"
//! （例如 `">=0.6.0 <0.7.0"`）。这里实现一个**够用且可测试**的子集，不引第三方
//! crate：整个项目只用到比较运算与 `^` / `~` / 通配符，引入 semver 只会多一份
//! 需要同步的依赖。
//!
//! 支持：
//! - 比较符：`>=` `>` `<=` `<` `=`（以及裸版本号，等价于 `=`）；
//! - 脱字符 `^1.2.3`、波浪号 `~1.2.3`；
//! - 通配符 `*`、`1.x`、`1.2.x`；
//! - 多个条件用空白或逗号分隔（**逻辑与**）。
//!
//! 不支持（会在解析期报错，而不是静默当作"匹配"）：`||`、连字符区间、预发布
//! 标签匹配。核心版本号本身不带预发布标签，这些语法对 `hostRange` 没有实际需求。

/// 版本号（忽略构建元数据；预发布标签参与比较）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// 预发布标签（`-beta.1` 中的 `beta.1`）。
    pub pre: Option<String>,
}

impl Version {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("版本号为空".to_string());
        }
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre.to_string())),
            None => (text, None),
        };
        let mut parts = core.split('.');
        let major = parse_number(parts.next())?;
        let minor = parse_number(parts.next())?;
        let patch = parse_number(parts.next())?;
        if parts.next().is_some() {
            return Err(format!("版本号段数过多: {text}"));
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

fn parse_number(part: Option<&str>) -> Result<u64, String> {
    let part = part.unwrap_or("0");
    if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("版本号含非数字段: {part}"));
    }
    part.parse::<u64>()
        .map_err(|e| format!("版本号数值溢出 {part}: {e}"))
}

/// 预发布版本小于同号正式版；两者都带预发布标签时按字符串比较。
impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch, &self.pre).cmp(&(
            other.major,
            other.minor,
            other.patch,
            &other.pre,
        ))
    }
}

/// 区间里的一个原子条件。
enum Comparator {
    Eq(u64, u64, u64),
    Gt(u64, u64, u64),
    Gte(u64, u64, u64),
    Lt(u64, u64, u64),
    Lte(u64, u64, u64),
    /// `^x.y.z`
    Caret(u64, u64, u64),
    /// `~x.y.z`
    Tilde(u64, u64, u64),
    /// `x.x` / `x.x.x` / `*`
    Wildcard(Option<u64>, Option<u64>),
}

impl Comparator {
    fn matches(&self, v: &Version) -> bool {
        use std::cmp::Ordering;
        match *self {
            Comparator::Eq(a, b, c) => cmp_release(v, a, b, c) == Ordering::Equal,
            Comparator::Gt(a, b, c) => cmp_release(v, a, b, c) == Ordering::Greater,
            Comparator::Gte(a, b, c) => cmp_release(v, a, b, c) != Ordering::Less,
            Comparator::Lt(a, b, c) => cmp_release(v, a, b, c) == Ordering::Less,
            Comparator::Lte(a, b, c) => cmp_release(v, a, b, c) != Ordering::Greater,
            Comparator::Caret(a, b, c) => {
                let upper = if a > 0 {
                    (a + 1, 0, 0)
                } else if b > 0 {
                    (0, b + 1, 0)
                } else {
                    (0, 0, c + 1)
                };
                cmp_release(v, a, b, c) != Ordering::Less
                    && cmp_release(v, upper.0, upper.1, upper.2) == Ordering::Less
            }
            Comparator::Tilde(a, b, c) => {
                let upper = if b > 0 || a > 0 {
                    (a, b + 1, 0)
                } else {
                    (a, b, c + 1)
                };
                cmp_release(v, a, b, c) != Ordering::Less
                    && cmp_release(v, upper.0, upper.1, upper.2) == Ordering::Less
            }
            Comparator::Wildcard(a, b) => {
                a.map(|x| v.major == x).unwrap_or(true)
                    && b.map(|x| v.minor == x).unwrap_or(true)
            }
        }
    }

    fn describe(&self) -> String {
        match *self {
            Comparator::Eq(a, b, c) => format!("={a}.{b}.{c}"),
            Comparator::Gt(a, b, c) => format!(">{a}.{b}.{c}"),
            Comparator::Gte(a, b, c) => format!(">={a}.{b}.{c}"),
            Comparator::Lt(a, b, c) => format!("<{a}.{b}.{c}"),
            Comparator::Lte(a, b, c) => format!("<={a}.{b}.{c}"),
            Comparator::Caret(a, b, c) => format!("^{a}.{b}.{c}"),
            Comparator::Tilde(a, b, c) => format!("~{a}.{b}.{c}"),
            Comparator::Wildcard(a, b) => format!("{}.{}.x", a.unwrap_or(0), b.unwrap_or(0)),
        }
    }
}

/// 与一个"正式版"三元组比较：同号时预发布版本更小。
fn cmp_release(v: &Version, major: u64, minor: u64, patch: u64) -> std::cmp::Ordering {
    match (v.major, v.minor, v.patch).cmp(&(major, minor, patch)) {
        std::cmp::Ordering::Equal => {
            if v.pre.is_some() {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        }
        other => other,
    }
}

/// 判断版本是否满足区间。
///
/// 返回 `Result<bool, String>`：**区间语法错误是错误，不是"不匹配"**。前者说明
/// 清单写坏了（应当禁用并提示），后者是正常的版本不兼容。
pub fn satisfies(version: &str, range: &str) -> Result<bool, String> {
    let v = Version::parse(version)?;
    let comparators = parse_range(range)?;
    Ok(comparators.iter().all(|c| c.matches(&v)))
}

/// 解析区间为原子条件列表。
fn parse_range(range: &str) -> Result<Vec<Comparator>, String> {
    let range = range.trim();
    if range.is_empty() {
        return Err("hostRange 为空".to_string());
    }
    if range.contains("||") {
        return Err(format!("hostRange 不支持 `||`（{range}）"));
    }

    // 允许 `>=0.6.0 <0.7.0` 与 `>=0.6.0, <0.7.0` 两种写法
    let mut out = Vec::new();
    for token in range.split(|c: char| c.is_whitespace() || c == ',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        out.push(parse_comparator(token, range)?);
    }
    if out.is_empty() {
        return Err(format!("hostRange 没有有效条件（{range}）"));
    }
    Ok(out)
}

fn parse_comparator(token: &str, range: &str) -> Result<Comparator, String> {
    if token == "*" {
        return Ok(Comparator::Wildcard(None, None));
    }

    // 前缀运算符按最长匹配
    let (op, body) = if let Some(rest) = token.strip_prefix(">=") {
        (">=", rest)
    } else if let Some(rest) = token.strip_prefix("<=") {
        ("<=", rest)
    } else if let Some(rest) = token.strip_prefix('>') {
        (">", rest)
    } else if let Some(rest) = token.strip_prefix('<') {
        ("<", rest)
    } else if let Some(rest) = token.strip_prefix('^') {
        ("^", rest)
    } else if let Some(rest) = token.strip_prefix('~') {
        ("~", rest)
    } else if let Some(rest) = token.strip_prefix('=') {
        ("=", rest)
    } else {
        ("=", token)
    };

    let body = body.trim();
    if body.is_empty() {
        return Err(format!("hostRange 条件缺少版本号（{range}）"));
    }

    // 通配符：只有裸版本号/`=` 才允许，`>=1.x` 这类没有意义
    if body.ends_with(".x") || body.ends_with(".X") {
        let prefix = &body[..body.len() - 2];
        let mut parts = prefix.split('.');
        let major = parts.next().and_then(|p| p.parse::<u64>().ok());
        let minor = parts.next().and_then(|p| p.parse::<u64>().ok());
        if parts.next().is_some() || major.is_none() {
            return Err(format!("hostRange 通配符写法非法（{range}）"));
        }
        if !matches!(op, "=" | "~" | "^") {
            return Err(format!("hostRange 通配符不能与 `{op}` 组合（{range}）"));
        }
        return Ok(match op {
            "^" | "~" => Comparator::Wildcard(major, minor),
            _ => Comparator::Wildcard(major, minor),
        });
    }

    let v = parse_loose(body)?;
    Ok(match op {
        "=" => Comparator::Eq(v.0, v.1, v.2),
        ">" => Comparator::Gt(v.0, v.1, v.2),
        ">=" => Comparator::Gte(v.0, v.1, v.2),
        "<" => Comparator::Lt(v.0, v.1, v.2),
        "<=" => Comparator::Lte(v.0, v.1, v.2),
        "^" => Comparator::Caret(v.0, v.1, v.2),
        "~" => Comparator::Tilde(v.0, v.1, v.2),
        other => return Err(format!("hostRange 未知运算符 `{other}`（{range}）")),
    })
}

/// `1` / `1.2` / `1.2.3` 都接受，缺省段补 0。
fn parse_loose(body: &str) -> Result<(u64, u64, u64), String> {
    let core = body.split('-').next().unwrap_or(body);
    let mut parts = core.split('.');
    let major = parse_number(parts.next())?;
    let minor = parse_number(parts.next())?;
    let patch = parse_number(parts.next())?;
    if parts.next().is_some() {
        return Err(format!("hostRange 版本号段数过多（{body}）"));
    }
    Ok((major, minor, patch))
}

/// 面向错误提示：把区间条件展开描述（`>=0.6.0 <0.7.0`）。
pub fn describe(range: &str) -> String {
    match parse_range(range) {
        Ok(list) => list
            .iter()
            .map(Comparator::describe)
            .collect::<Vec<_>>()
            .join(" "),
        Err(_) => range.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(version: &str, range: &str) -> bool {
        satisfies(version, range).unwrap_or_else(|e| panic!("{version} in {range}: {e}"))
    }

    #[test]
    fn comparator_ranges_match() {
        assert!(ok("0.6.0", ">=0.6.0 <0.7.0"));
        assert!(ok("0.6.9", ">=0.6.0 <0.7.0"));
        assert!(!ok("0.7.0", ">=0.6.0 <0.7.0"));
        assert!(!ok("0.5.9", ">=0.6.0 <0.7.0"));
        assert!(ok("0.6.0", ">=0.6.0, <0.7.0"));
    }

    #[test]
    fn caret_and_tilde_follow_npm_semantics() {
        assert!(ok("0.6.5", "^0.6.0"));
        assert!(!ok("0.7.0", "^0.6.0"));
        assert!(ok("1.9.0", "^1.2.0"));
        assert!(!ok("2.0.0", "^1.2.0"));
        assert!(ok("1.2.9", "~1.2.0"));
        assert!(!ok("1.3.0", "~1.2.0"));
    }

    #[test]
    fn wildcards_and_star() {
        assert!(ok("1.2.3", "*"));
        assert!(ok("1.9.9", "1.x"));
        assert!(!ok("2.0.0", "1.x"));
        assert!(ok("1.2.8", "1.2.x"));
        assert!(!ok("1.3.0", "1.2.x"));
    }

    #[test]
    fn prerelease_is_lower_than_release() {
        assert!(ok("0.7.0-beta.1", "<0.7.0"));
        assert!(!ok("0.7.0-beta.1", ">=0.7.0"));
        assert!(!ok("0.6.0-beta.1", "=0.6.0"));
    }

    #[test]
    fn malformed_range_is_an_error_not_a_mismatch() {
        for bad in ["", " ", ">=0.6.0 || <0.7.0", ">=1.x", ">=", "1.2.3.4", "abc"] {
            assert!(satisfies("0.6.0", bad).is_err(), "{bad:?} 应报错");
        }
    }

    #[test]
    fn version_parse_rejects_garbage() {
        for bad in ["", "1..2", "1.2.-3", "v1.2.3", "1.2.3.4"] {
            assert!(Version::parse(bad).is_err(), "{bad:?} 应报错");
        }
        assert_eq!(
            Version::parse("1.2").unwrap(),
            Version {
                major: 1,
                minor: 2,
                patch: 0,
                pre: None
            }
        );
    }
}