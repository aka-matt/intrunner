use crate::{
    Command,
    app::{self, Event, Job, Settings},
};
use anyhow::{Result, ensure};
use crossterm::{
    event::{self, KeyCode as K, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::*,
};
use ratatui::{
    prelude::*,
    widgets::{Block, Clear, List, ListState, Paragraph},
};
use std::{
    io::{self, IsTerminal, Write},
    sync::{atomic::Ordering, mpsc::Sender},
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthChar;

struct TerminalGuard(bool);
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        if self.0 {
            let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
        }
    }
}
fn key() -> Result<Option<KeyEvent>> {
    if event::poll(Duration::from_millis(35))?
        && let event::Event::Key(k) = event::read()?
        && k.kind == KeyEventKind::Press
    {
        return Ok(Some(k));
    }
    Ok(None)
}
fn ctrl_c(k: KeyEvent) -> bool {
    k.code == K::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL)
}
fn edit(buf: &mut String, k: K) {
    match k {
        K::Char(c) if !c.is_control() && buf.len() < 4096 => buf.push(c),
        K::Backspace => {
            buf.pop();
        }
        _ => (),
    }
}
pub fn cli(settings: Settings, cmd: Command) -> Result<bool> {
    let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
    let _guard = if interactive {
        enable_raw_mode()?;
        Some(TerminalGuard(false))
    } else {
        None
    };
    let config = settings.config.clone();
    let job = app::start(settings, cmd);
    let mut question = None;
    let mut buf = String::new();
    loop {
        let event = if interactive {
            if let Some(k) = key()? {
                if ctrl_c(k) || k.code == K::Esc {
                    job.cancel.store(true, Ordering::SeqCst);
                    question = None;
                    eprint!("\r\n");
                } else if question.is_some() {
                    if k.code == K::Enter {
                        let reply: Sender<String> = question.take().unwrap();
                        let _ = reply.send(std::mem::take(&mut buf));
                        eprint!("\r\n");
                    } else {
                        edit(&mut buf, k.code);
                        eprint!("\r\x1b[2K> {}", config.clean(&buf));
                        io::stderr().flush()?;
                    }
                }
            }
            match job.rx.try_recv() {
                Ok(e) => e,
                Err(std::sync::mpsc::TryRecvError::Empty) => continue,
                Err(_) => return Ok(false),
            }
        } else {
            job.rx.recv()?
        };
        match event {
            Event::Output(s) => {
                if interactive && io::stdout().is_terminal() {
                    print!("{s}\r\n")
                } else {
                    println!("{s}")
                }
            }
            Event::Info(s) => {
                if interactive {
                    eprint!("{}\r\n", s.replace('\n', "\r\n"))
                } else {
                    eprintln!("{s}")
                }
            }
            Event::Prompt {
                label,
                confirm,
                reply,
            } if interactive => {
                eprint!(
                    "{} {}\r\n> ",
                    label.replace('\n', "\r\n"),
                    if confirm { "[y/N]" } else { "" }
                );
                io::stderr().flush()?;
                question = Some(reply)
            }
            Event::Prompt { .. } => (),
            Event::End(ok) => return Ok(ok),
        }
    }
}

enum Mode {
    Generate,
    Local,
    Resume,
    Arguments(String),
    Answer(Sender<String>),
}
struct Dialog {
    mode: Mode,
    label: String,
    buf: String,
    offset: usize,
    confirm: bool,
}
impl Dialog {
    fn docked(&self) -> bool {
        self.confirm && matches!(self.label.as_str(), app::REVIEW | app::SAVE)
    }
    fn new(mode: Mode, label: String, confirm: bool) -> Self {
        Self {
            mode,
            label,
            buf: String::new(),
            offset: 0,
            confirm,
        }
    }
}
fn page(s: &str, width: u16, height: u16, offset: &mut usize) -> String {
    let mut lines = vec![];
    for line in s.split('\n') {
        let (mut start, mut col) = (0, 0);
        for (i, ch) in line.char_indices() {
            let size = ch.width().unwrap_or(0);
            if col + size > width as usize {
                lines.push(&line[start..i]);
                start = i;
                col = 0;
            }
            col += size;
        }
        lines.push(&line[start..]);
    }
    *offset = (*offset).min(lines.len().saturating_sub(height as usize));
    lines
        .into_iter()
        .skip(*offset)
        .take(height as usize)
        .collect::<Vec<_>>()
        .join("\n")
}
pub fn tui(mut settings: Settings) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "TUI 需要交互终端"
    );
    enable_raw_mode()?;
    let _guard = TerminalGuard(true);
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut names = settings.list()?;
    let mut selection = ListState::default().with_selected(Some(0));
    let mut log = "选择脚本后按 Enter 复用，按 g 生成，按 r 输入工作区内 .js 路径。".to_string();
    let mut status = "就绪";
    let mut job: Option<Job> = None;
    let mut dialog: Option<Dialog> = None;
    let mut start = Instant::now();
    let mut elapsed = 0;
    let mut offset = 0;
    loop {
        if let Some(j) = &job {
            elapsed = start.elapsed().as_secs();
            match j.rx.try_recv() {
                Ok(Event::Output(s)) => {
                    let result = match serde_json::from_str::<serde_json::Value>(&s) {
                        Ok(serde_json::Value::String(text)) => settings.config.clean(&text),
                        Ok(v) => serde_json::to_string_pretty(&v)?,
                        Err(_) => s,
                    };
                    log.push_str("\n── 结果 ──\n");
                    log.push_str(&result);
                    offset = usize::MAX;
                }
                Ok(Event::Info(s)) => {
                    log.push('\n');
                    log.push_str(&s);
                    offset = usize::MAX;
                }
                Ok(Event::Prompt {
                    label,
                    confirm,
                    reply,
                }) => {
                    dialog = Some(Dialog::new(Mode::Answer(reply), label, confirm));
                }
                Ok(Event::End(ok)) => {
                    status = if ok { "完成" } else { "失败" };
                    job = None;
                    dialog = None;
                    names = settings.list()?;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    status = "中止";
                    job = None;
                    dialog = None;
                }
                _ => (),
            }
        }
        terminal.draw(|f| {
            let [body, bar] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(2)]).areas(f.area());
            let review = dialog.as_ref().is_some_and(Dialog::docked);
            let content = Rect {
                height: body.height.saturating_sub(if review { 4 } else { 0 }),
                ..body
            };
            let [left, right] =
                Layout::horizontal([Constraint::Percentage(24), Constraint::Min(1)]).areas(content);
            let block = |name| {
                Block::bordered()
                    .title(name)
                    .border_style(Style::new().fg(Color::Cyan))
            };
            f.render_stateful_widget(
                List::new(names.iter().map(|name| settings.config.clean(name)))
                    .block(block(" 脚本库 "))
                    .highlight_style(Style::new().black().on_cyan()),
                left,
                &mut selection,
            );
            let text = page(
                &log,
                right.width.saturating_sub(2),
                right.height.saturating_sub(2),
                &mut offset,
            );
            f.render_widget(
                Paragraph::new(text).block(block(" 需求 / 源码 / 输出 ")),
                right,
            );
            let budget = format!(
                "{status} · {elapsed}s · 限时 {}s · {} MiB · 每脚本 Fuel {}",
                settings.config.limits.seconds,
                settings.config.limits.memory_mib,
                settings.config.limits.fuel
            );
            let keys = "g 生成  d 草稿  r 本地  t 测试  a 参数运行  ↑↓ 选择  PgUp/Dn 滚动  +/- 时限  f/F fuel  m/M 内存  Ctrl+C 取消  q 退出";
            f.render_widget(Paragraph::new(format!("{budget}\n{keys}")).cyan(), bar);
            if let Some(d) = dialog.as_mut() {
                let area = if d.docked() {
                    Rect::new(
                        body.x,
                        body.bottom().saturating_sub(4),
                        body.width,
                        4.min(body.height),
                    )
                } else {
                    body.inner(Margin {
                        horizontal: body.width / 12,
                        vertical: body.height / 5,
                    })
                };
                f.render_widget(Clear, area);
                let title = if d.confirm && d.label.ends_with("允许单次发送？") {
                    " 允许单次发送？ · PgUp/Dn 查看正文 · y + Enter 同意 · 默认拒绝 "
                } else if d.confirm {
                    " 宿主确认 · y + Enter 同意 · 默认拒绝 "
                } else {
                    " 输入 · Enter 提交 · Esc 取消 "
                };
                let label = page(
                    &d.label,
                    area.width.saturating_sub(2),
                    area.height.saturating_sub(3),
                    &mut d.offset,
                );
                f.render_widget(
                    Paragraph::new(format!("{label}\n> {}", settings.config.clean(&d.buf))).block(
                        Block::bordered()
                            .title(title)
                            .border_style(Style::new().yellow()),
                    ),
                    area,
                );
            }
        })?;
        let Some(k) = key()? else { continue };
        if ctrl_c(k) || k.code == K::Esc {
            if let Some(j) = &job {
                j.cancel.store(true, Ordering::SeqCst);
            }
            dialog = None;
            continue;
        }
        let mut command = None;
        let index = selection.selected().unwrap_or(0);
        if let Some(d) = dialog.as_mut() {
            match k.code {
                K::PageUp if d.docked() => offset = offset.saturating_sub(5),
                K::PageDown if d.docked() => offset = offset.saturating_add(5),
                K::PageUp => d.offset = d.offset.saturating_sub(5),
                K::PageDown => d.offset = d.offset.saturating_add(5),
                K::Enter => {
                    let d = dialog.take().unwrap();
                    match d.mode {
                        Mode::Answer(reply) => {
                            let _ = reply.send(d.buf);
                        }
                        Mode::Generate => command = Some(Command::Generate { task: d.buf }),
                        Mode::Arguments(script) => {
                            command = Some(Command::Run {
                                script,
                                args: Some(d.buf),
                            })
                        }
                        Mode::Resume => command = Some(Command::Resume { name: d.buf }),
                        Mode::Local => {
                            command = Some(Command::Run {
                                args: None,
                                script: d.buf,
                            })
                        }
                    }
                }
                code => edit(&mut d.buf, code),
            }
        } else {
            match k.code {
                K::PageUp => offset = offset.saturating_sub(5),
                K::PageDown => offset = offset.saturating_add(5),
                _ if job.is_some() => (),
                K::Char('q') => break,
                K::Char('g') => {
                    dialog = Some(Dialog::new(Mode::Generate, "任务需求".into(), false))
                }
                K::Char('d') => {
                    let names = settings.drafts()?;
                    if names.is_empty() {
                        log = "暂无草稿".into();
                    } else {
                        dialog = Some(Dialog::new(
                            Mode::Resume,
                            format!(
                                "恢复草稿 · 输入名称\n{}",
                                settings.config.clean(&names.join("\n"))
                            ),
                            false,
                        ))
                    }
                }
                K::Char('r') => {
                    dialog = Some(Dialog::new(Mode::Local, "本地脚本路径".into(), false))
                }
                K::Char('f') => {
                    settings.config.limits.fuel = (settings.config.limits.fuel / 2).max(1)
                }
                K::Char('F') => {
                    settings.config.limits.fuel = settings.config.limits.fuel.saturating_mul(2)
                }
                K::Char('m') => {
                    settings.config.limits.memory_mib =
                        (settings.config.limits.memory_mib / 2).max(1)
                }
                K::Char('M') => {
                    settings.config.limits.memory_mib =
                        (settings.config.limits.memory_mib * 2).min(1024)
                }
                K::Char('+') => {
                    settings.config.limits.seconds = (settings.config.limits.seconds + 5).min(600)
                }
                K::Char('-') => {
                    settings.config.limits.seconds =
                        settings.config.limits.seconds.saturating_sub(5).max(1)
                }
                K::Up => selection.select(Some(index.saturating_sub(1))),
                K::Down => selection.select(Some((index + 1).min(names.len().saturating_sub(1)))),
                K::Char('a') => {
                    if let Some(name) = names.get(index) {
                        dialog = Some(Dialog::new(
                            Mode::Arguments(name.clone()),
                            format!("{} · JSON 参数（勿输入密钥）", settings.config.clean(name)),
                            false,
                        ))
                    }
                }
                K::Char('t') => {
                    if let Some(s) = names.get(index) {
                        command = Some(Command::Test { script: s.clone() })
                    }
                }
                K::Enter => {
                    if let Some(s) = names.get(index) {
                        command = Some(Command::Run {
                            args: None,
                            script: s.clone(),
                        })
                    }
                }
                _ => (),
            }
        }
        if let Some(cmd) = command {
            log.clear();
            start = Instant::now();
            status = "运行中";
            job = Some(app::start(settings.clone(), cmd));
        }
    }
    Ok(())
}
