use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ShortcutError {
    #[error(
        "Choose a single key: an arrow key, Space, a letter, or a function key (F1-F12)."
    )]
    InvalidDragKey,
    #[error("Invalid idle shortcut `{0}`. Use modifiers + key (e.g. Option+F) or F1-F12.")]
    InvalidIdleShortcut(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShortcutPressGate {
    down: bool,
    captured: bool,
    reserve_repeats: bool,
}

impl ShortcutPressGate {
    pub fn is_down(&self) -> bool {
        self.down
    }

    pub fn reset(&mut self) {
        self.down = false;
        self.captured = false;
        self.reserve_repeats = false;
    }

    pub fn reserve_repeats_for_gesture(&mut self) {
        if self.down {
            self.reserve_repeats = true;
        }
    }

    pub fn process(&mut self, key_down: bool, eligible: bool) -> (bool, bool) {
        if key_down {
            if self.down {
                return (self.captured || self.reserve_repeats, false);
            }
            self.down = true;
            self.captured = eligible;
            return (self.captured, self.captured);
        }
        let consume = self.captured;
        self.down = false;
        self.captured = false;
        self.reserve_repeats = false;
        (consume, false)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShortcutOrderGate {
    held: bool,
    mouse_down: bool,
    opened: bool,
    origin_x: i32,
    origin_y: i32,
}

impl ShortcutOrderGate {
    pub fn held(&self) -> bool {
        self.held
    }

    pub fn key_down(&mut self, primary_held: bool) -> bool {
        if self.held {
            return false;
        }
        self.held = true;
        if !primary_held {
            self.mouse_down = false;
            self.opened = false;
            return false;
        }
        self.opened = true;
        true
    }

    pub fn key_up(&mut self) {
        self.held = false;
        self.mouse_down = false;
    }

    pub fn mouse_down(&mut self, x: i32, y: i32) {
        self.mouse_down = true;
        self.origin_x = x;
        self.origin_y = y;
    }

    pub fn mouse_up(&mut self) {
        self.mouse_down = false;
        self.opened = false;
    }

    pub fn mouse_move(&mut self, x: i32, y: i32) -> bool {
        if !self.held
            || !self.mouse_down
            || self.opened
            || ((x as i64 - self.origin_x as i64).abs() < 8
                && (y as i64 - self.origin_y as i64).abs() < 8)
        {
            return false;
        }
        self.opened = true;
        true
    }

    pub fn reset(&mut self) {
        self.held = false;
        self.mouse_down = false;
        self.opened = false;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelCommand {
    FlipFace,
    NextPreset,
    ToggleZip,
    QuickLook,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DragTriggerShortcut {
    pub id: String,
    pub display_name: String,
    pub key_code: Option<u16>,
    pub modifier_only: Option<String>,
}

impl DragTriggerShortcut {
    pub const DEFAULT: &'static str = "DOWN";

    pub fn parse(raw: Option<&str>) -> Result<Self, ShortcutError> {
        let Some(raw_str) = raw else {
            return Err(ShortcutError::InvalidDragKey);
        };
        let norm = raw_str.trim().to_ascii_lowercase().replace(' ', "");
        if norm.is_empty() || norm.contains('+') {
            return Err(ShortcutError::InvalidDragKey);
        }

        match norm.as_str() {
            "down" | "downarrow" | "arrowdown" => Ok(Self {
                id: "DOWN".into(),
                display_name: "Down Arrow".into(),
                key_code: Some(125),
                modifier_only: None,
            }),
            "up" | "uparrow" | "arrowup" => Ok(Self {
                id: "UP".into(),
                display_name: "Up Arrow".into(),
                key_code: Some(126),
                modifier_only: None,
            }),
            "left" | "leftarrow" | "arrowleft" => Ok(Self {
                id: "LEFT".into(),
                display_name: "Left Arrow".into(),
                key_code: Some(123),
                modifier_only: None,
            }),
            "right" | "rightarrow" | "arrowright" => Ok(Self {
                id: "RIGHT".into(),
                display_name: "Right Arrow".into(),
                key_code: Some(124),
                modifier_only: None,
            }),
            "space" | "spacebar" => Ok(Self {
                id: "SPACE".into(),
                display_name: "Space".into(),
                key_code: Some(49),
                modifier_only: None,
            }),
            "tab" => Ok(Self {
                id: "TAB".into(),
                display_name: "Tab".into(),
                key_code: Some(48),
                modifier_only: None,
            }),
            "oem102" | "oem_102" | "vk_oem_102" | "<>" | "<" | ">" => Ok(Self {
                id: "OEM102".into(),
                display_name: "<>".into(),
                key_code: Some(10),
                modifier_only: None,
            }),
            "fn" | "function" | "globe" => Ok(Self {
                id: "FN".into(),
                display_name: "Fn / Globe".into(),
                key_code: Some(63),
                modifier_only: Some("fn".into()),
            }),
            "option" | "alt" => Ok(Self {
                id: "OPTION".into(),
                display_name: "Option".into(),
                key_code: None,
                modifier_only: Some("option".into()),
            }),
            "control" | "ctrl" => Ok(Self {
                id: "CONTROL".into(),
                display_name: "Control".into(),
                key_code: None,
                modifier_only: Some("control".into()),
            }),
            "shift" => Ok(Self {
                id: "SHIFT".into(),
                display_name: "Shift".into(),
                key_code: None,
                modifier_only: Some("shift".into()),
            }),
            "command" | "cmd" => Ok(Self {
                id: "COMMAND".into(),
                display_name: "Command".into(),
                key_code: None,
                modifier_only: Some("command".into()),
            }),
            other => {
                if let Some(fnum_str) = other.strip_prefix('f') {
                    if let Ok(n) = fnum_str.parse::<u8>() {
                        if let Some(kc) = function_key_code(n) {
                            return Ok(Self {
                                id: format!("F{n}"),
                                display_name: format!("F{n}"),
                                key_code: Some(kc),
                                modifier_only: None,
                            });
                        }
                    }
                }
                if other.len() == 1 {
                    let ch = other.chars().next().unwrap();
                    if let Some(kc) = ascii_key_code(ch) {
                        let upper = ch.to_ascii_uppercase().to_string();
                        return Ok(Self {
                            id: upper.clone(),
                            display_name: upper,
                            key_code: Some(kc),
                            modifier_only: None,
                        });
                    }
                }
                Err(ShortcutError::InvalidDragKey)
            }
        }
    }

    pub fn monitor_flag_value(&self) -> &str {
        match self.id.as_str() {
            "DOWN" => "Down",
            "UP" => "Up",
            "LEFT" => "Left",
            "RIGHT" => "Right",
            "SPACE" => "Space",
            "TAB" => "Tab",
            "FN" => "Fn",
            "OPTION" => "Option",
            "CONTROL" => "Control",
            "SHIFT" => "Shift",
            "COMMAND" => "Command",
            other => other,
        }
    }

    pub fn matches_key(&self, key_code: u16, is_modifier_event: bool) -> bool {
        if is_modifier_event {
            return self.key_code == Some(key_code);
        }
        self.modifier_only.is_none() && self.key_code == Some(key_code)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleShortcut {
    pub command: bool,
    pub option: bool,
    pub control: bool,
    pub shift: bool,
    pub key: String,
    pub key_code: u16,
}

impl IdleShortcut {
    pub const DEFAULT: &'static str = "Option+F";

    pub fn parse(raw: &str) -> Result<Self, ShortcutError> {
        let normalized = raw
            .replace('⌘', "Command+")
            .replace('⌥', "Option+")
            .replace('⌃', "Control+")
            .replace('⇧', "Shift+");
        let parts: Vec<String> = normalized
            .split('+')
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            return Err(ShortcutError::InvalidIdleShortcut(raw.to_string()));
        }

        let mut command = false;
        let mut option = false;
        let mut control = false;
        let mut shift = false;

        for mod_tok in &parts[..parts.len() - 1] {
            match mod_tok.as_str() {
                "cmd" | "command" | "super" | "meta" => command = true,
                "opt" | "option" | "alt" => option = true,
                "ctrl" | "control" => control = true,
                "shift" => shift = true,
                _ => return Err(ShortcutError::InvalidIdleShortcut(raw.to_string())),
            }
        }

        let key_tok = &parts[parts.len() - 1];
        let (canonical_key, key_code, is_fn) = match key_tok.as_str() {
            "space" | "spacebar" => ("Space".to_string(), 49u16, false),
            "tab" => ("Tab".to_string(), 48u16, false),
            "down" | "downarrow" => ("Down".to_string(), 125u16, false),
            "up" | "uparrow" => ("Up".to_string(), 126u16, false),
            "left" | "leftarrow" => ("Left".to_string(), 123u16, false),
            "right" | "rightarrow" => ("Right".to_string(), 124u16, false),
            other => {
                if other.len() > 1 {
                    if let Some(fnum_str) = other.strip_prefix('f') {
                        if let Ok(n) = fnum_str.parse::<u8>() {
                            if let Some(kc) = function_key_code(n) {
                                (format!("F{n}"), kc, true)
                            } else {
                                return Err(ShortcutError::InvalidIdleShortcut(raw.to_string()));
                            }
                        } else {
                            return Err(ShortcutError::InvalidIdleShortcut(raw.to_string()));
                        }
                    } else {
                        return Err(ShortcutError::InvalidIdleShortcut(raw.to_string()));
                    }
                } else if other.len() == 1 {
                    let ch = other.chars().next().unwrap();
                    if let Some(kc) = ascii_key_code(ch) {
                        (ch.to_ascii_uppercase().to_string(), kc, false)
                    } else {
                        return Err(ShortcutError::InvalidIdleShortcut(raw.to_string()));
                    }
                } else {
                    return Err(ShortcutError::InvalidIdleShortcut(raw.to_string()));
                }
            }
        };

        if !command && !option && !control && !shift && !is_fn {
            return Err(ShortcutError::InvalidIdleShortcut(
                "non-function idle shortcut requires at least one modifier".to_string(),
            ));
        }

        Ok(Self {
            command,
            option,
            control,
            shift,
            key: canonical_key,
            key_code,
        })
    }

    pub fn canonical_id(&self) -> String {
        let mut parts = Vec::new();
        if self.command {
            parts.push("Command");
        }
        if self.option {
            parts.push("Option");
        }
        if self.control {
            parts.push("Control");
        }
        if self.shift {
            parts.push("Shift");
        }
        parts.push(&self.key);
        parts.join("+")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WheelPlacement {
    pub x: i32,
    pub y: i32,
    pub size: i32,
}

/// Port of FLIP `Native.Clamp`: keeps the wheel centered on cursor inside visible screen work-area.
pub fn clamp_wheel_placement(
    cursor_x: i32,
    cursor_y: i32,
    desired_size: i32,
    area: ScreenRect,
) -> WheelPlacement {
    let size = desired_size.min(area.width).min(area.height).max(0);
    let max_x = area.x + area.width - size;
    let max_y = area.y + area.height - size;
    let x = (cursor_x - size / 2).clamp(area.x, max_x.max(area.x));
    let y = (cursor_y - size / 2).clamp(area.y, max_y.max(area.y));
    WheelPlacement { x, y, size }
}

fn function_key_code(n: u8) -> Option<u16> {
    match n {
        1 => Some(122),
        2 => Some(120),
        3 => Some(99),
        4 => Some(118),
        5 => Some(96),
        6 => Some(97),
        7 => Some(98),
        8 => Some(100),
        9 => Some(101),
        10 => Some(109),
        11 => Some(103),
        12 => Some(111),
        _ => None,
    }
}

fn ascii_key_code(ch: char) -> Option<u16> {
    match ch.to_ascii_lowercase() {
        'a' => Some(0),
        's' => Some(1),
        'd' => Some(2),
        'f' => Some(3),
        'h' => Some(4),
        'g' => Some(5),
        'z' => Some(6),
        'x' => Some(7),
        'c' => Some(8),
        'v' => Some(9),
        'b' => Some(11),
        'q' => Some(12),
        'w' => Some(13),
        'e' => Some(14),
        'r' => Some(15),
        'y' => Some(16),
        't' => Some(17),
        '1' => Some(18),
        '2' => Some(19),
        '3' => Some(20),
        '4' => Some(21),
        '6' => Some(22),
        '5' => Some(23),
        '9' => Some(25),
        '7' => Some(26),
        '8' => Some(28),
        '0' => Some(29),
        'o' => Some(31),
        'u' => Some(32),
        'i' => Some(34),
        'p' => Some(35),
        'l' => Some(37),
        'j' => Some(38),
        'k' => Some(40),
        'n' => Some(45),
        'm' => Some(46),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_shortcut_parses_default_option_f_and_modifiers() {
        let opt_f = IdleShortcut::parse("Option+F").unwrap();
        assert!(opt_f.option && opt_f.key == "F" && opt_f.key_code == 3);
        let mac_sym = IdleShortcut::parse("⌥+F").unwrap();
        assert_eq!(opt_f, mac_sym);
        let cmd_shift_f = IdleShortcut::parse("⌘+⇧+F").unwrap();
        assert!(cmd_shift_f.command && cmd_shift_f.shift && cmd_shift_f.key == "F");
        let f8 = IdleShortcut::parse("F8").unwrap();
        assert_eq!(f8.key, "F8");
    }

    #[test]
    fn drag_trigger_roundtrip_and_invalid_rejection() {
        for id in [
            "DOWN", "UP", "LEFT", "RIGHT", "SPACE", "TAB", "OEM102", "FN", "F1", "F8", "F12",
            "OPTION", "A", "7",
        ] {
            let parsed = DragTriggerShortcut::parse(Some(id)).unwrap();
            let round = DragTriggerShortcut::parse(Some(&parsed.id)).unwrap();
            assert_eq!(parsed, round);
        }

        for bad in ["Escape", "Return", "", "Option+Space", "UnknownKey"] {
            assert!(DragTriggerShortcut::parse(Some(bad)).is_err());
        }
    }

    #[test]
    fn press_gate_and_order_gate_match_upstream_tests() {
        let mut gate = ShortcutPressGate::default();
        assert_eq!(gate.process(true, true), (true, true));
        assert_eq!(gate.process(true, true), (true, false));
        assert_eq!(gate.process(false, false), (true, false));
        assert_eq!(gate.process(true, false), (false, false));

        let mut typing = ShortcutPressGate::default();
        assert_eq!(typing.process(true, false), (false, false));
        assert_eq!(typing.process(true, true), (false, false));
        assert_eq!(typing.process(false, true), (false, false));

        let mut order = ShortcutOrderGate::default();
        assert!(!order.key_down(false));
        order.mouse_down(100, 100);
        assert!(!order.mouse_move(105, 104));
        assert!(order.mouse_move(112, 104));
        order.key_up();
        order.mouse_up();
        assert!(order.key_down(true));
    }

    #[test]
    fn clamp_keeps_wheel_inside_monitor_bounds() {
        let area = ScreenRect {
            x: 100,
            y: 50,
            width: 1440,
            height: 900,
        };
        let p = clamp_wheel_placement(110, 60, 480, area);
        assert_eq!(p.x, 100);
        assert_eq!(p.y, 50);
    }
}
