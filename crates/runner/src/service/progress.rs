//! Numbered installation steps: one line refreshed in place on a terminal,
//! one plain line per state change everywhere else (CI, log files, TERM=dumb).

use std::{
    io::{IsTerminal, Stdout, Write},
    time::{Duration, Instant},
};

/// Steps of `service install` itself. The bootstrap scripts pass how many they
/// have already shown, so the whole installation reads as one sequence.
const STEPS: usize = 3;
const PREVIOUS_STEPS: &str = "FERRY_INSTALL_STEP";

pub(super) struct Progress<W: Write> {
    out: W,
    /// Terminal columns when refreshing in place; `None` prints plain lines.
    width: Option<fn() -> usize>,
    step: usize,
    total: usize,
    title: &'static str,
    started: Instant,
    open: bool,
    drawn: usize,
    reported: String,
}

impl Progress<Stdout> {
    pub(super) fn stdout() -> Self {
        let out = std::io::stdout();
        let term = std::env::var("TERM");
        let dumb = term.as_deref() == Ok("dumb") || (cfg!(unix) && term.is_err());
        let width = (out.is_terminal() && !dumb).then_some(columns as fn() -> usize);
        let previous = std::env::var(PREVIOUS_STEPS)
            .ok()
            .and_then(|value| value.parse().ok())
            .filter(|value| *value < 100)
            .unwrap_or(0);
        Self::new(out, width, previous)
    }
}

impl<W: Write> Progress<W> {
    pub(super) fn new(out: W, width: Option<fn() -> usize>, previous: usize) -> Self {
        Self {
            out,
            width,
            step: previous,
            total: previous + STEPS,
            title: "",
            started: Instant::now(),
            open: false,
            drawn: 0,
            reported: String::new(),
        }
    }

    pub(super) fn begin(&mut self, title: &'static str) {
        self.step += 1;
        self.title = title;
        self.started = Instant::now();
        self.open = true;
        self.reported.clear();
        let text = format!("{}…", self.label());
        self.show(&text, true);
    }

    /// `detail` (seconds, process ids) refreshes on a terminal; plain output
    /// gets a new line only when `state` itself changes.
    pub(super) fn update(&mut self, state: &str, detail: &str) {
        let changed = self.reported != state;
        if changed {
            self.reported = state.to_owned();
        }
        let text = format!("{}：{state}，{detail}", self.label());
        self.show(&text, changed);
    }

    /// A line that stays, for something the operator may want to act on.
    pub(super) fn note(&mut self, text: &str) {
        self.clear();
        let _ = writeln!(self.out, "{text}");
        let _ = self.out.flush();
    }

    pub(super) fn finish(&mut self, outcome: &str) {
        self.open = false;
        let text = format!(
            "{}：{outcome}（{}s）",
            self.label(),
            self.started.elapsed().as_secs()
        );
        self.note(&text);
    }

    /// Leaves an empty line for a command that prints by itself.
    pub(super) fn clear(&mut self) {
        if self.drawn > 0 {
            let _ = write!(self.out, "\r{}\r", " ".repeat(self.drawn));
            let _ = self.out.flush();
            self.drawn = 0;
        }
    }

    pub(super) fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    fn label(&self) -> String {
        format!("[{}/{}] {}", self.step, self.total, self.title)
    }

    fn show(&mut self, text: &str, changed: bool) {
        match self.width {
            Some(width) => {
                let (text, cells) = fit(text, width().saturating_sub(1));
                // Spaces instead of an erase sequence: older Windows consoles
                // do not interpret escape codes.
                let rest = " ".repeat(self.drawn.saturating_sub(cells));
                let _ = write!(self.out, "\r{text}{rest}");
                self.drawn = cells;
            }
            None if changed => {
                let _ = writeln!(self.out, "{text}");
            }
            None => return,
        }
        let _ = self.out.flush();
    }
}

/// A step abandoned by an error still leaves its final state on screen.
impl<W: Write> Drop for Progress<W> {
    fn drop(&mut self) {
        if self.open {
            self.finish("失败");
        }
    }
}

/// Cuts to the available columns so the line never wraps. Non-ASCII counts as
/// two columns, which is right for Chinese and safe for everything else.
fn fit(text: &str, width: usize) -> (String, usize) {
    let mut cells = 0;
    let mut kept = String::new();
    for c in text.chars() {
        let size = if c.is_ascii() { 1 } else { 2 };
        if cells + size > width {
            break;
        }
        cells += size;
        kept.push(c);
    }
    (kept, cells)
}

fn columns() -> usize {
    #[cfg(unix)]
    let width = unsafe {
        let mut size: libc::winsize = std::mem::zeroed();
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) == 0 {
            usize::from(size.ws_col)
        } else {
            0
        }
    };
    #[cfg(windows)]
    let width = unsafe {
        use windows_sys::Win32::System::Console::{
            CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE,
        };
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE), &mut info) != 0 {
            usize::try_from(info.srWindow.Right - info.srWindow.Left + 1).unwrap_or(0)
        } else {
            0
        }
    };
    if width == 0 { 80 } else { width }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(
        width: Option<fn() -> usize>,
        steps: impl FnOnce(&mut Progress<&mut Vec<u8>>),
    ) -> String {
        let mut out = Vec::new();
        steps(&mut Progress::new(&mut out, width, 3));
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_terminal_refreshes_one_line_without_wrapping_and_keeps_the_final_state() {
        let text = render(Some(|| 40), |progress| {
            progress.begin("停止旧服务");
            for second in 0..5 {
                progress.update(
                    "等待进程退出",
                    &format!("{second}s/60s，剩余进程 {}", "1234 ".repeat(20)),
                );
            }
            progress.finish("已停止");
        });
        assert_eq!(text.matches('\n').count(), 1, "{text:?}");
        assert!(
            text.ends_with("\r[4/6] 停止旧服务：已停止（0s）\n"),
            "{text:?}"
        );
        assert!(text.contains("等待进程退出，4s/60s"), "{text:?}");
        assert!(!text.contains('\u{1b}'));
        for frame in text.split(['\r', '\n']) {
            assert!(fit(frame, usize::MAX).1 <= 39, "{frame:?}");
        }
    }

    #[test]
    fn a_shorter_frame_erases_the_longer_one_before_it() {
        let text = render(Some(|| 80), |progress| {
            progress.begin("x");
            progress.update("s", "0123456789");
            progress.update("s", "0");
            progress.finish("ok");
        });
        assert!(text.contains("\r[4/6] x：s，0         \r"), "{text:?}");
    }

    #[test]
    fn plain_output_has_one_line_per_state_change_and_no_control_characters() {
        let text = render(None, |progress| {
            progress.begin("停止旧服务");
            for second in 0..5 {
                progress.update("等待在途任务结束", &format!("{second}s/600s"));
            }
            progress.update("等待进程退出", "5s/65s");
            progress.finish("已停止");
        });
        assert_eq!(
            text,
            "[4/6] 停止旧服务…\n[4/6] 停止旧服务：等待在途任务结束，0s/600s\n[4/6] 停止旧服务：等待进程退出，5s/65s\n[4/6] 停止旧服务：已停止（0s）\n"
        );
    }

    #[test]
    fn an_abandoned_step_is_reported_as_failed() {
        for width in [None, Some((|| 80) as fn() -> usize)] {
            let text = render(width, |progress| progress.begin("安装程序"));
            assert!(text.ends_with("[4/6] 安装程序：失败（0s）\n"), "{text:?}");
        }
    }
}
