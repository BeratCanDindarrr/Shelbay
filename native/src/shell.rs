use crate::*;
use base64::prelude::*;

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Shell {
    pub integrated: bool,
    pub code: Option<i32>,
    pub running: bool,
    pub paused: bool,
    pub risk: String,
    pub usage: String,
    pub tokens: Option<(u64, u64)>,
    pub request: String,
    pub permission_seq: u64,
    pub prompt_id: String,
    #[serde(skip)]
    pub(crate) tail: String,
    #[serde(skip)]
    pub(crate) line: String,
    #[serde(skip)]
    pub files: Vec<String>,
    #[serde(skip)]
    pub armed_key: String,
    #[serde(skip)]
    pub armed: Option<Instant>,
}
impl Shell {
    pub fn badge(&self) -> String {
        if self.paused {
            return "Tavan · durdu".into();
        }
        if !self.usage.is_empty() {
            return self.usage.clone();
        }
        if self.running {
            return "●".into();
        }
        match self.code {
            Some(0) => "✓ 0".into(),
            Some(n) => format!("× {n}"),
            None => String::new(),
        }
    }
    pub fn observe(&mut self, part: &str) {
        self.observe_session(part, false);
    }
    pub fn observe_session(&mut self, part: &str, structured: bool) {
        let mut text = std::mem::take(&mut self.tail);
        text.push_str(part);
        for cmd in text.split("\x1b]133;").skip(1) {
            let Some((cmd, _)) = cmd.split_once(['\x07', '\x1b']) else {
                continue;
            };
            match cmd.split(';').next() {
                Some("C") => {
                    self.running = true;
                    self.code = None;
                }
                Some("D") => {
                    self.running = false;
                    self.code = cmd.split(';').nth(1).and_then(|c| c.parse().ok());
                }
                _ => {}
            }
        }
        if let Some((_, rest)) = text.rsplit_once('\x1b')
            && rest.len() < 12288
            && !rest.contains('\x07')
        {
            self.tail = format!("\x1b{rest}");
        }
        for p in part.split_inclusive('\n') {
            if self.line.len() < 1024 {
                self.line
                    .push_str(&p[..p.floor_char_boundary(p.len().min(1024))]);
            }
            if !p.ends_with('\n') {
                continue;
            }
            if self.line.contains("SHELBAY_OPEN ") {
                for file in links::outputs(&inbox::strip(&self.line, false)) {
                    if !self.files.contains(&file) && self.files.len() < 12 {
                        self.files.push(file);
                    }
                }
            }
            if !self.line.contains("NT_") {
                self.line.clear();
                continue;
            }
            let cleaned = inbox::strip(&self.line, false);
            let line = cleaned.trim();
            if let Some(msg) = line.strip_prefix("NT_COST ") {
                self.usage = msg.chars().take(46).collect();
            }
            if structured
                && let Some((input, output)) = line
                    .strip_prefix("NT_TOKENS ")
                    .and_then(|s| s.split_once(' '))
                && let (Ok(input), Ok(output)) = (input.parse(), output.parse())
            {
                self.tokens = Some((input, output));
            }
            if line.starts_with("NT_LIMIT ") {
                self.paused = true;
            }
            if let Some(id) = line.strip_prefix("NT_IMAGE ")
                && !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            {
                self.prompt_id = id.into();
            }
            if structured && (line == "NT_RESOLVED" || line.starts_with("NT_PERMISSION ")) {
                self.permission_seq = self.permission_seq.wrapping_add(1);
                self.armed = None;
                self.armed_key.clear();
                self.risk.clear();
                self.request = line
                    .strip_prefix("NT_PERMISSION ")
                    .unwrap_or_default()
                    .chars()
                    .take(140)
                    .collect();
            }
            self.line.clear();
        }
    }
}
pub fn setup(test: bool) -> Vec<String> {
    let mut body = String::from(
        r#"
Import-Module PSReadLine -ErrorAction Stop
Set-PSReadLineKeyHandler -Chord F12 -Function AddLine
Set-PSReadLineKeyHandler -Chord F11 -Function BackwardKillWord
Set-PSReadLineKeyHandler -Chord F10 -ScriptBlock {
  $s='';$pos=0
  [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$s,[ref]$pos)
  $a=$s.Substring(0,$pos).LastIndexOf([char]10)+1
  $b=$s.IndexOf([char]10,$pos)
  if($b -lt 0){$b=$s.Length}
  [Microsoft.PowerShell.PSConsoleReadLine]::Delete($a,$b-$a)
}
Set-PSReadLineKeyHandler -Chord F9 -ScriptBlock {
  $s='';$pos=0
  [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$s,[ref]$pos)
  $p=$s.Substring(0,$pos).TrimEnd(' ',[char]9).TrimEnd('.','!','?')
  $a=1+$p.LastIndexOfAny([char[]](".!?"+[char]10))
  [Microsoft.PowerShell.PSConsoleReadLine]::Delete($a,$pos-$a)
}
Set-PSReadLineKeyHandler -Chord F8 -Function BackwardWord
Set-PSReadLineKeyHandler -Chord F7 -Function NextWord
Set-PSReadLineKeyHandler -Chord F6 -Function KillWord
Set-PSReadLineKeyHandler -Chord Enter -ScriptBlock {
  $s='';$pos=0
  [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$s,[ref]$pos)
  $label=''
  if($s.Length -le 2048){$label=[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($s))}
  [Console]::Write("$([char]27)]133;C;nt=$label$([char]7)")
  [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()
}
function global:prompt {
  $ok=$?
  $n=if($ok){0}elseif($global:LASTEXITCODE){$global:LASTEXITCODE}else{1}
  $e=[char]27;$b=[char]7
  [Console]::Write("$e]133;D;$n$b$e]133;A$b")
  "PS $($executionContext.SessionState.Path.CurrentLocation)> "
}
"#,
    );
    if test {
        body.push_str("\nSet-PSReadLineOption -HistorySaveStyle SaveNothing\n")
    }
    vec![
        "-NoLogo".into(),
        "-NoProfile".into(),
        "-NoExit".into(),
        "-EncodedCommand".into(),
        BASE64_STANDARD.encode(
            body.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        ),
    ]
}

pub fn edit_key(
    key: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
    integrated: bool,
    bracketed: bool,
) -> Option<&'static str> {
    Some(match key {
        "enter" if shift && integrated => "\x1b[24~",
        "enter" if shift && bracketed => "\x1b[200~\n\x1b[201~",
        "enter" if shift => "",
        "backspace" if alt && integrated => "\x1b[21~",
        "backspace" if ctrl && shift && integrated => "\x1b[20~",
        "backspace" if ctrl && integrated => "\x1b[23~",
        "backspace" if ctrl => "\x17",
        "backspace" if alt => "\x15\x0b",
        "left" if shift && !ctrl && !alt => "\x1b[1;2D",
        "right" if shift && !ctrl && !alt => "\x1b[1;2C",
        "left" if ctrl && integrated => "\x1b[19~",
        "right" if ctrl && integrated => "\x1b[18~",
        "delete" if ctrl && integrated => "\x1b[17~",
        "left" if ctrl => "\x1b[1;5D",
        "right" if ctrl => "\x1b[1;5C",
        "delete" if ctrl => "\x1b[3;5~",
        "pageup" => "\x1b[5~",
        "pagedown" => "\x1b[6~",
        _ => return None,
    })
}
pub fn paste(text: &str, bracketed: bool) -> String {
    let text: String = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text.replace(['\n', '\t'], " ")
    }
}
pub fn word_left(s: &str, pos: usize) -> usize {
    let prefix = s[..pos].trim_end_matches(|c: char| c.is_whitespace() && c != '\n');
    let word = prefix.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    if word.len() == pos {
        s.floor_char_boundary(pos.saturating_sub(1))
    } else {
        word.len()
    }
}
pub fn word_right(s: &str, pos: usize) -> usize {
    let t = s[pos..]
        .trim_start_matches(|c: char| c.is_whitespace() && c != '\n')
        .trim_start_matches(|c: char| c.is_alphanumeric() || c == '_');
    if s.len() - t.len() == pos {
        s.ceil_char_boundary((pos + 1).min(s.len()))
    } else {
        s.len() - t.len()
    }
}
pub fn erase(s: &str, pos: usize, ctrl: bool, shift: bool, alt: bool) -> std::ops::Range<usize> {
    let p = &s[..pos];
    if alt {
        let start = p.rfind('\n').map_or(0, |a| a + 1);
        let end = s[pos..].find('\n').map_or(s.len(), |i| i + pos);
        return start..end;
    }
    let a = if ctrl && shift {
        p.trim_end_matches([' ', '\t', '.', '!', '?'])
            .rfind(['.', '!', '?', '\n'])
            .map_or(0, |i| i + 1)
    } else if ctrl {
        word_left(s, pos)
    } else {
        s.floor_char_boundary(pos.saturating_sub(1))
    };
    a..pos
}
impl Native {
    pub fn draft_command(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.get(i) else {
            return;
        };
        if let Some(cmd) = s.selection.as_ref().and_then(|sel| sel.command()) {
            self.share_terminal(i, cmd, false, 0, cx);
        } else {
            self.status = "Önce bir komut bloğu seç".into();
        }
        cx.notify()
    }
}
#[test]
fn token_report_requires_structured_complete_counts() {
    let mut s: Shell = serde_json::from_str("{}").unwrap();
    s.observe("NT_TOKENS 8 5\r\n");
    s.observe_session(
        "│ NT_TOKENS 2 3\r\nNT_TOKENS -1 3\r\nNT_TOKENS 1 2 3\r\nNT_TOK",
        true,
    );
    assert_eq!(s.tokens, None);
    s.observe_session("ENS 42 0\r\n", true);
    assert_eq!(s.tokens, Some((42, 0)));
}

#[test]
fn simultaneous_identical_requests_are_scoped_and_rearmed() {
    let mut sessions: [Shell; 5] = Default::default();
    let prompt = "NT_PERMISSION ACP delete · same\r\n";
    for s in &mut sessions {
        s.observe_session("NT_PERM", true);
        s.observe_session("ISSION ACP delete · same\r\n", true);
        s.armed = Some(Instant::now());
        assert_eq!(s.permission_seq, 1);
    }
    sessions[1].observe_session("NT_RESOLVED\r\n", true);
    sessions[3].observe_session(&format!("NT_RESOLVED\r\n{prompt}"), true);
    for (i, s) in sessions.iter().enumerate() {
        assert_eq!(s.request.is_empty(), i == 1);
        assert_eq!(s.armed.is_none(), matches!(i, 1 | 3));
    }
    assert_eq!(sessions[3].permission_seq, 3);
    let mut manual = Shell::default();
    manual.observe(prompt);
    assert!(manual.request.is_empty());
}

#[test]
fn osc_and_edit() {
    for integrated in [true, false] {
        assert_eq!(
            edit_key("left", false, true, false, integrated, false),
            Some("\x1b[1;2D")
        );
        assert_eq!(
            edit_key("right", false, true, false, integrated, false),
            Some("\x1b[1;2C")
        );
        assert_eq!(
            edit_key("left", false, false, false, integrated, false),
            None
        );
    }
    let mut s = Shell::default();
    s.observe("\x1b]133;C\x07");
    assert!(s.running);
    s.observe("\x1b]13");
    s.observe("3;D;17\x07");
    assert_eq!(s.code, Some(17));
    s.observe("\x1b[?9001h\x1b]0;worker.exe\x07\x1b[?25hNT_IMAGE task_Aa\x1b[m\r\n");
    assert_eq!(s.prompt_id, "task_Aa");
    s.observe("│ SHELBAY_");
    s.observe("OPEN docs/notlar.md\r\nSHELBAY_OPEN ../private.json\r\n");
    assert_eq!(s.files, ["docs/notlar.md"]);
    let line = "Bir. İki güzel\nüç";
    let end = line.find('\n').unwrap();
    assert_eq!(&line[erase(line, end, true, false, false)], "güzel");
    assert_eq!(&line[erase(line, end, true, true, false)], " İki güzel");
    assert_eq!(&line[erase(line, 8, false, false, true)], "Bir. İki güzel");
    assert_eq!(paste("x\r\ny\x1b\x03", false), "x y");
    assert!(
        !edit_key("enter", false, true, false, true, false)
            .unwrap()
            .contains('\r')
    );
}
