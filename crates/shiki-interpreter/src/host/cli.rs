//! Interpreter CLI operations. Parsing never terminates the host process.
use super::{Control, Policy, Result, int, string, text};
use crate::{
    cli::{Command, Field, Scalar, local},
    value::Value,
};
use clap::{
    Arg, ArgAction, ArgMatches, Command as Parser, builder::PossibleValuesParser,
    parser::ValueSource,
};
use shiki_syntax::{Diagnostic, Fallible, Literal, Span};
use std::{
    io::{self, IsTerminal, Write},
    sync::{Mutex, mpsc},
    time::Duration,
};

#[path = "../frame.rs"]
mod frame;

impl Command {
    fn parser(&self, root: bool, completions: bool) -> Parser {
        let mut cmd = Parser::new(self.name.clone()).disable_help_subcommand(true);
        if !completions {
            cmd = cmd.about(self.about.clone());
        }
        if let Some(version) = &self.version {
            cmd = cmd.version(if completions {
                "1".to_owned()
            } else {
                version.clone()
            });
        }
        for field in &self.fields {
            cmd = cmd.arg(field.argument(completions));
        }
        if let Some(group) = &self.commands {
            cmd = cmd.subcommand_required(!group.optional);
            for (_, child) in &group.variants {
                cmd = cmd.subcommand(child.parser(false, completions));
            }
        }
        if root {
            cmd = cmd.arg(
                Arg::new("completions")
                    .long("completions")
                    .value_name("SHELL")
                    .help("Generate shell completions")
                    .value_parser(["bash", "zsh", "fish"])
                    .exclusive(true),
            );
        }
        cmd
    }

    fn record_value(&self, matches: &ArgMatches, policy: &Policy, span: Span) -> Result<Value> {
        let mut fields = std::collections::BTreeMap::new();
        for field in &self.fields {
            fields.insert(field.key.clone(), field.value(matches, policy, span)?);
        }
        if let Some(group) = &self.commands {
            let mut selected = vec![];
            if let Some((name, sub)) = matches.subcommand() {
                let (variant, child) = group.variants.iter().find(|(_, c)| c.name == name).unwrap();
                let mut payload = vec![];
                if !child.record.is_empty() {
                    payload.push(child.record_value(sub, policy, span)?);
                }
                selected.push(Value::variant(variant, payload, span).map_err(|d| d.message)?);
            }
            let value = if group.optional {
                option(selected, span)?
            } else {
                selected.pop().ok_or("missing subcommand")?
            };
            fields.insert(group.field.clone(), value);
        }
        Value::record(&self.record, fields, span).map_err(|d| d.message.into())
    }
}

fn option(values: Vec<Value>, span: Span) -> Result<Value> {
    Value::variant(
        if values.is_empty() { "None" } else { "Some" },
        values,
        span,
    )
    .map_err(|d| d.message.into())
}

impl Field {
    fn id(&self) -> String {
        format!("field-{}", self.key)
    }

    fn argument(&self, completions: bool) -> Arg {
        let a = &self.attrs;
        let mut arg = Arg::new(self.id()).required(self.required());
        if let Some(s) = &a.short {
            arg = arg.short(s.chars().next().unwrap());
        }
        if let Some(s) = &a.long {
            arg = arg.long(s.clone());
        }
        if !completions {
            let mut help = a.help.clone();
            if let Some(env) = &a.env {
                help.push_str(&format!(" [env: {env}]"));
            }
            if let Some(value) = &a.default {
                help.push_str(&format!(" [default: {value}]"));
            }
            if !help.is_empty() {
                arg = arg.help(help.trim().to_owned());
            }
        }
        if a.count || (self.flag() && self.many) {
            return arg.action(ArgAction::Count);
        }
        if self.flag() {
            return arg.action(ArgAction::SetTrue);
        }
        arg = arg.value_name(self.key.to_ascii_uppercase());
        if self.many {
            arg = arg.action(ArgAction::Append);
            if a.positional {
                arg = arg.num_args(1..);
            }
        }
        match &self.scalar {
            Scalar::Choice(tags) => arg.value_parser(PossibleValuesParser::new(
                tags.iter().map(|s| local(s).to_owned()),
            )),
            Scalar::Int | Scalar::Float => arg.allow_negative_numbers(true),
            _ => arg,
        }
    }

    fn value(&self, matches: &ArgMatches, policy: &Policy, span: Span) -> Result<Value> {
        let id = self.id();
        if self.attrs.count {
            return Ok(int(matches.get_count(&id) as i64));
        }
        let label = if let Some(long) = &self.attrs.long {
            format!("--{long}")
        } else if let Some(short) = &self.attrs.short {
            format!("-{short}")
        } else {
            self.key.to_ascii_uppercase()
        };
        let convert = |s: &str| {
            self.scalar
                .convert(s, span)
                .map_err(|msg| format!("invalid value for '{label}': {msg}"))
        };
        let mut values = vec![];
        if matches.value_source(&id) == Some(ValueSource::CommandLine) {
            if self.flag() {
                let n = if self.many { matches.get_count(&id) } else { 1 };
                values.resize(n.into(), Value::Lit(Literal::Bool(true)));
            } else if let Some(raw) = matches.get_many::<String>(&id) {
                for s in raw {
                    values.push(convert(s)?);
                }
            }
        } else {
            // Explicit CLI values win without consulting process state. Environment
            // contents never reach clap, --help, completion scripts or diagnostics.
            let fallback = self
                .attrs
                .env
                .as_ref()
                .map(|key| policy.environment_value(key))
                .transpose()?
                .flatten();
            if let Some(s) = fallback.as_ref().or(self.attrs.default.as_ref()) {
                values.push(convert(s)?);
            } else if self.flag() && !self.optional && !self.many {
                values.push(Value::Lit(Literal::Bool(false)));
            }
        }
        if self.optional {
            return option(values, span);
        }
        if self.many {
            return Value::array(values, span).map_err(|d| d.message.into());
        }
        values
            .pop()
            .ok_or_else(|| format!("missing required argument '{label}'").into())
    }
}

// A single on-demand reader per CLI run. A blocked OS read cannot pin a
// cancelled worker. A later call consumes the pending line, without read-ahead.
pub(super) struct Reader {
    request: mpsc::Sender<()>,
    lines: mpsc::Receiver<io::Result<Option<String>>>,
    pending: bool,
}
impl Reader {
    fn start() -> io::Result<Self> {
        let (request, requests) = mpsc::channel();
        let (sender, lines) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            while requests.recv().is_ok() {
                let mut line = String::new();
                let result = io::stdin()
                    .read_line(&mut line)
                    .map(|n| (n != 0).then_some(line));
                if sender.send(result).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self {
            request,
            lines,
            pending: false,
        })
    }

    fn next(&mut self, control: &Control) -> Result<Option<String>> {
        if !self.pending {
            self.request.send(())?;
            self.pending = true;
        }
        loop {
            control.waits_now();
            match self.lines.recv_timeout(Duration::from_millis(5)) {
                Err(mpsc::RecvTimeoutError::Timeout) if !control.cancelled() => continue,
                Err(err) => return Err(err.into()),
                Ok(line) => {
                    self.pending = false;
                    return Ok(line?);
                }
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Input {
    pub enabled: bool,
    offset: Mutex<usize>,
    reader: Mutex<Option<Reader>>,
    // Bytes of a line that `Io` reads on `Stdin` left unconsumed. Both
    // `Cli.read_line` and `Stdin` read these first (ADR 0082).
    pending: Mutex<Vec<u8>>,
}

// The shared stdin position as a buffered source of whole lines.
struct Stdin<'a> {
    policy: &'a Policy,
    control: &'a Control,
    pending: std::sync::MutexGuard<'a, Vec<u8>>,
}

impl super::io::Fill for Stdin<'_> {
    fn fill(&mut self) -> Result<&[u8]> {
        if self.pending.is_empty()
            && let Some(line) = self.policy.stdin_line(self.control, "Io.stdin")?
        {
            self.pending.extend_from_slice(line.as_bytes());
        }
        Ok(&self.pending)
    }
    fn consume(&mut self, n: usize) {
        self.pending.drain(..n);
    }
}

impl Control {
    pub(crate) fn cli_exit(&self, code: u8, span: Span) -> Diagnostic {
        self.cli_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(span, true);
        Diagnostic::new("SHK-R011", span, format!("CLI requested exit {code}"))
    }
}

impl Policy {
    pub(crate) fn cli_parse(
        &self,
        control: &Control,
        spec: &Command,
        out: &mut dyn Write,
        span: Span,
    ) -> Fallible<Value> {
        let display = |code: u8, message: &str, out: &mut dyn Write| -> Fallible<Value> {
            if code != 0 {
                // Leave rendering to the caller, including its structured diagnostic mode.
                control
                    .cli_status
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(span, false);
                return Err(Diagnostic::new("SHK-R011", span, message));
            }
            out.write_all(message.as_bytes())
                .map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
            Err(control.cli_exit(code, span))
        };

        let completion = match self.arguments.as_slice() {
            [option, shell] if option == "--completions" => Some(shell.as_str()),
            [option] => option.strip_prefix("--completions="),
            _ => None,
        };
        if let Some(shell) = completion {
            use clap_complete::Shell;
            let shell = match shell {
                "bash" => Shell::Bash,
                "zsh" => Shell::Zsh,
                "fish" => Shell::Fish,
                _ => return display(2, "error: expected --completions bash, zsh or fish\n", out),
            };
            let mut script = vec![];
            clap_complete::generate(shell, &mut spec.parser(true, true), &spec.name, &mut script);
            out.write_all(&script)
                .map_err(|e| Diagnostic::new("SHK-R006", span, e.to_string()))?;
            return Err(control.cli_exit(0, span));
        }
        let mut parser = spec.parser(true, false);
        let matches = match parser
            .try_get_matches_from_mut(std::iter::once(&spec.name).chain(&self.arguments))
        {
            Ok(matches) => matches,
            Err(error) => {
                return display(
                    if error.use_stderr() { 2 } else { 0 },
                    &error.to_string(),
                    out,
                );
            }
        };
        match spec.record_value(&matches, self, span) {
            Ok(record) => super::outcome(Ok(record), span),
            Err(error) => display(
                2,
                &parser
                    .error(clap::error::ErrorKind::ValueValidation, error.to_string())
                    .to_string(),
                out,
            ),
        }
    }

    /// The next raw line of standard input, including its LF.
    fn stdin_line(&self, control: &Control, name: &str) -> Result<Option<String>> {
        Ok(if let Some(input) = &self.input {
            let mut offset = self.cli_input.offset.lock().unwrap();
            let line = input[*offset..].split_inclusive('\n').next();
            *offset += line.map_or(0, str::len);
            line.map(str::to_owned)
        } else if self.cli_input.enabled {
            let mut slot = loop {
                if let Ok(reader) = self.cli_input.reader.try_lock() {
                    break reader;
                }
                if control.cancelled() {
                    return Err("task cancelled".into());
                }
                control.pause(Duration::from_millis(5));
            };
            if slot.is_none() {
                *slot = Some(Reader::start()?);
            }
            slot.as_mut().unwrap().next(control)?
        } else {
            return Err(format!("permission denied: {name}").into());
        })
    }

    /// `Io.read`, `Io.read_until` and `Io.read_line` on `Stdin`.
    pub(super) fn stdin_read(
        &self,
        control: &Control,
        name: &str,
        args: &[Value],
        chunk: usize,
        line: usize,
    ) -> Result<Option<Value>> {
        let mut source = Stdin {
            policy: self,
            control,
            pending: self.cli_input.pending.lock().unwrap(),
        };
        super::io::read(&mut source, name, args, chunk, line)
    }

    pub(super) fn cli_io(&self, control: &Control, name: &str, args: &[Value]) -> Result<Value> {
        let stdout = self.cli_input.enabled && io::stdout().is_terminal();
        let stderr = self.stderr && io::stderr().is_terminal();
        match name {
            "Cli.read_frame" => {
                let body = if let Some(input) = &self.input {
                    let mut offset = self.cli_input.offset.lock().unwrap();
                    let mut bytes = &input.as_bytes()[*offset..];
                    let body = frame::read(&mut bytes)?;
                    *offset = input.len() - bytes.len();
                    body
                } else if self.cli_input.enabled {
                    io::stdout().flush()?;
                    frame::read(io::stdin().lock())?
                } else {
                    return Err("permission denied: Cli.read_frame".into());
                };
                Ok(string(body))
            }
            "Cli.read_line" => {
                let pending = std::mem::take(&mut *self.cli_input.pending.lock().unwrap());
                let next = if pending.is_empty() {
                    self.stdin_line(control, name)?
                } else {
                    // Finish the line an `Io` read on `Stdin` began.
                    let mut line = String::from_utf8(pending).map_err(|_| "invalid UTF-8 line")?;
                    if !line.ends_with('\n')
                        && let Some(rest) = self.stdin_line(control, name)?
                    {
                        line.push_str(&rest);
                    }
                    Some(line)
                };
                let lines = next.map(|mut line| {
                    if line.ends_with('\n') {
                        line.pop();
                        if line.ends_with('\r') {
                            line.pop();
                        }
                    }
                    string(line)
                });
                option(lines.into_iter().collect(), Span::default())
            }
            "Cli.is_terminal" => Ok(Value::Lit(Literal::Bool(match text(&args[0]) {
                "stdout" => stdout,
                "stderr" => stderr,
                _ => return Err("expected stdout or stderr".into()),
            }))),
            "Cli.color" => {
                let code = match text(&args[1]) {
                    "black" => 30,
                    "red" => 31,
                    "green" => 32,
                    "yellow" => 33,
                    "blue" => 34,
                    "magenta" => 35,
                    "cyan" => 36,
                    "white" => 37,
                    other => {
                        return Err(format!(
                            "unknown terminal color; {}",
                            shiki_syntax::suggest::unknown_value(
                                other,
                                &[
                                    "black", "red", "green", "yellow", "blue", "magenta", "cyan",
                                    "white"
                                ]
                            )
                        )
                        .into());
                    }
                };
                let value = text(&args[0]);
                Ok(string(
                    if stdout && std::env::var_os("NO_COLOR").is_none_or(|s| s.is_empty()) {
                        format!("\x1b[{code}m{value}\x1b[0m")
                    } else {
                        value.to_owned()
                    },
                ))
            }
            "Cli.progress" => {
                let (done, total, label) = (args[0].integer(), args[1].integer(), text(&args[2]));
                if total <= 0 || !(0..=total).contains(&done) {
                    return Err("expected 0 <= done <= total and total > 0".into());
                }
                if stderr {
                    let mut out = io::stderr().lock();
                    write!(
                        out,
                        "\r\x1b[2K{label} {done}/{total} ({:3}%)",
                        100 * done as i128 / total as i128
                    )?;
                    if done == total {
                        writeln!(out)?;
                    }
                    out.flush()?;
                }
                Ok(Value::Lit(Literal::Unit))
            }
            _ => unreachable!(),
        }
    }
}
