//! 从终端读主密码等（无回显），或在 `--password-stdin` 时从标准输入逐行读。

use crate::error::{CliError, Result};
use pw_core::model::SecretString;
use std::io::{BufRead, IsTerminal, Write};
use zeroize::Zeroizing;

/// 读一个机密值。`from_stdin` 时从标准输入读一行（每次调用读下一行），否则从终端无回显读。
pub fn read_secret(prompt: &str, from_stdin: bool) -> Result<SecretString> {
    let value = if from_stdin && !std::io::stdin().is_terminal() {
        let mut line = Zeroizing::new(String::new());
        let n = std::io::stdin().lock().read_line(&mut line)?;
        if n == 0 {
            return Err(CliError::Usage(format!("标准输入里没有{prompt}")));
        }
        Zeroizing::new(line.trim_end_matches(['\r', '\n']).to_string())
    } else {
        if !std::io::stdin().is_terminal() {
            return Err(CliError::Usage(format!(
                "标准输入不是交互式终端，无法无回显地读取{prompt}；可以用 --password-stdin 从标准输入读"
            )));
        }
        Zeroizing::new(prompt_hidden(&format!("{prompt}：")).map_err(|e| {
            CliError::Usage(format!(
                "无法从终端读取{prompt}（{e}）。不是交互式终端时可以用 --password-stdin 从标准输入读"
            ))
        })?)
    };
    if value.is_empty() {
        return Err(CliError::Usage(format!("{prompt}不能为空")));
    }
    Ok(SecretString::new(value.as_str()))
}

/// 在终端显示提示并无回显地读一行。
///
/// Windows 上 rpassword 把提示按 UTF-8 字节直接写进控制台，中文代码页（如 936）下会显示成乱码；
/// 标准错误走 Rust 标准库的控制台输出（按 UTF-16 写），中文正常，所以提示由这里打印，rpassword 只负责读。
fn prompt_hidden(prompt: &str) -> std::io::Result<String> {
    #[cfg(windows)]
    {
        let mut err = std::io::stderr().lock();
        err.write_all(prompt.as_bytes())?;
        err.flush()?;
        drop(err);
        rpassword::read_password()
    }
    #[cfg(not(windows))]
    {
        rpassword::prompt_password(prompt)
    }
}

/// 读一个新主密码：终端里输两遍确认。
pub fn new_password(prompt: &str, from_stdin: bool) -> Result<SecretString> {
    let first = read_secret(prompt, from_stdin)?;
    if !from_stdin {
        let again = read_secret(&format!("再输一遍{prompt}"), false)?;
        if again.expose() != first.expose() {
            return Err(CliError::Usage("两次输入的密码不一样".into()));
        }
    }
    Ok(first)
}

/// 读一行普通输入（有回显）。
pub fn read_line(prompt: &str) -> Result<String> {
    eprint!("{prompt}：");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let s = line.trim().to_string();
    if s.is_empty() {
        return Err(CliError::Usage(format!("{prompt}不能为空")));
    }
    Ok(s)
}

/// 问是否继续（只在交互式终端里问；不是终端时返回 `None`）。
pub fn confirm(question: &str) -> Result<Option<bool>> {
    if !std::io::stdin().is_terminal() {
        return Ok(None);
    }
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(Some(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes" | "是"
    )))
}
