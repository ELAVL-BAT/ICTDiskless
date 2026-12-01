//! Remote command deserialization and Windows execution for `ictd-agent` (§9.13).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::process::Command;
use tracing::{info, warn};

/// Remote management command returned by `POST /agent/v1/heartbeat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentCommand {
    Reboot,
    Shutdown,
    Logoff,
    Message { text: String },
}

/// Process invocation specification derived from an [`AgentCommand`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandProcessSpec {
    pub program: &'static str,
    pub args: Vec<String>,
}

/// Parses a single command JSON value into [`AgentCommand`].
///
/// Accepts the canonical `{"type": "..."}` tagged representation as well as
/// simple string (`"reboot"`) or externally-tagged (`{"message": {"text": "..."}}`) forms.
pub fn parse_command(value: &serde_json::Value) -> Option<AgentCommand> {
    if let Ok(cmd) = serde_json::from_value::<AgentCommand>(value.clone()) {
        return Some(cmd);
    }

    if let Some(s) = value.as_str() {
        return match s.trim().to_ascii_lowercase().as_str() {
            "reboot" => Some(AgentCommand::Reboot),
            "shutdown" => Some(AgentCommand::Shutdown),
            "logoff" => Some(AgentCommand::Logoff),
            _ => None,
        };
    }

    if let Some(obj) = value.as_object() {
        if let Some(kind) = obj
            .get("command")
            .or_else(|| obj.get("kind"))
            .and_then(|v| v.as_str())
        {
            return match kind.trim().to_ascii_lowercase().as_str() {
                "reboot" => Some(AgentCommand::Reboot),
                "shutdown" => Some(AgentCommand::Shutdown),
                "logoff" => Some(AgentCommand::Logoff),
                "message" => {
                    obj.get("text")
                        .and_then(|v| v.as_str())
                        .map(|text| AgentCommand::Message {
                            text: text.to_string(),
                        })
                }
                _ => None,
            };
        }

        if let Some(msg) = obj
            .get("message")
            .or_else(|| obj.get("Message"))
            .and_then(|v| v.as_object())
        {
            if let Some(text) = msg.get("text").and_then(|v| v.as_str()) {
                return Some(AgentCommand::Message {
                    text: text.to_string(),
                });
            }
        }
    }

    None
}

/// Parses a list of JSON command objects, logging and skipping unrecognized entries.
#[must_use]
pub fn parse_commands(values: &[serde_json::Value]) -> Vec<AgentCommand> {
    let mut out = Vec::with_capacity(values.len());
    for raw in values {
        match parse_command(raw) {
            Some(cmd) => out.push(cmd),
            None => warn!(command = %raw, "ignoring unrecognized agent command"),
        }
    }
    out
}

/// Maps an [`AgentCommand`] to the Windows command-line tool and arguments.
#[must_use]
pub fn build_process_spec(cmd: &AgentCommand) -> Option<CommandProcessSpec> {
    match cmd {
        AgentCommand::Reboot => Some(CommandProcessSpec {
            program: "shutdown.exe",
            args: vec!["/r".into(), "/t".into(), "5".into(), "/f".into()],
        }),
        AgentCommand::Shutdown => Some(CommandProcessSpec {
            program: "shutdown.exe",
            args: vec!["/s".into(), "/t".into(), "5".into(), "/f".into()],
        }),
        AgentCommand::Logoff => Some(CommandProcessSpec {
            program: "shutdown.exe",
            args: vec!["/l".into()],
        }),
        AgentCommand::Message { text } => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(CommandProcessSpec {
                    program: "msg.exe",
                    args: vec!["*".into(), trimmed.to_string()],
                })
            }
        }
    }
}

/// Executes a single [`AgentCommand`] using standard Windows utilities.
pub fn execute_command(cmd: &AgentCommand) -> Result<()> {
    let Some(spec) = build_process_spec(cmd) else {
        warn!("skipping empty message command");
        return Ok(());
    };

    info!(program = spec.program, args = ?spec.args, "executing agent command");
    let output = Command::new(spec.program)
        .args(&spec.args)
        .output()
        .with_context(|| format!("failed to spawn {}", spec.program))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        anyhow::bail!(
            "{} exited with {:?}: {} {}",
            spec.program,
            output.status.code(),
            stdout.trim(),
            stderr.trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_canonical_agent_commands() {
        let raw = r#"[
            {"type": "reboot"},
            {"type": "shutdown"},
            {"type": "logoff"},
            {"type": "message", "text": "Save your work! Lab closes in 5 minutes."}
        ]"#;
        let values: Vec<serde_json::Value> = serde_json::from_str(raw).unwrap();
        let parsed = parse_commands(&values);
        assert_eq!(
            parsed,
            vec![
                AgentCommand::Reboot,
                AgentCommand::Shutdown,
                AgentCommand::Logoff,
                AgentCommand::Message {
                    text: "Save your work! Lab closes in 5 minutes.".to_string()
                }
            ]
        );
    }

    #[test]
    fn deserializes_fallback_command_shapes_and_skips_unknown() {
        let raw = r#"[
            "reboot",
            {"kind": "shutdown"},
            {"message": {"text": "Hello"}},
            {"type": "unknown_future_cmd"}
        ]"#;
        let values: Vec<serde_json::Value> = serde_json::from_str(raw).unwrap();
        let parsed = parse_commands(&values);
        assert_eq!(
            parsed,
            vec![
                AgentCommand::Reboot,
                AgentCommand::Shutdown,
                AgentCommand::Message {
                    text: "Hello".to_string()
                }
            ]
        );
    }

    #[test]
    fn builds_expected_windows_command_specs() {
        assert_eq!(
            build_process_spec(&AgentCommand::Reboot),
            Some(CommandProcessSpec {
                program: "shutdown.exe",
                args: vec!["/r".into(), "/t".into(), "5".into(), "/f".into()],
            })
        );
        assert_eq!(
            build_process_spec(&AgentCommand::Shutdown),
            Some(CommandProcessSpec {
                program: "shutdown.exe",
                args: vec!["/s".into(), "/t".into(), "5".into(), "/f".into()],
            })
        );
        assert_eq!(
            build_process_spec(&AgentCommand::Logoff),
            Some(CommandProcessSpec {
                program: "shutdown.exe",
                args: vec!["/l".into()],
            })
        );
        assert_eq!(
            build_process_spec(&AgentCommand::Message {
                text: "  Hello class  ".into()
            }),
            Some(CommandProcessSpec {
                program: "msg.exe",
                args: vec!["*".into(), "Hello class".into()],
            })
        );
        assert_eq!(
            build_process_spec(&AgentCommand::Message { text: "   ".into() }),
            None
        );
    }
}
