use global_hotkey::GlobalHotKeyManager;
use global_hotkey::HotKeyState;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};

#[derive(Clone, Copy)]
pub struct HotkeyPreset {
    pub label: &'static str,
    pub modifiers: Option<Modifiers>,
    pub code: Code,
}

pub const PRESETS: &[HotkeyPreset] = &[
    HotkeyPreset { label: "F8", modifiers: None, code: Code::F8 },
    HotkeyPreset { label: "F9", modifiers: None, code: Code::F9 },
    HotkeyPreset { label: "F6", modifiers: None, code: Code::F6 },
    HotkeyPreset { label: "Ctrl+Alt+D", modifiers: Some(Modifiers::CONTROL.union(Modifiers::ALT)), code: Code::KeyD },
    HotkeyPreset { label: "Ctrl+Alt+Space", modifiers: Some(Modifiers::CONTROL.union(Modifiers::ALT)), code: Code::Space },
];

pub struct HotkeyController {
    manager: GlobalHotKeyManager,
    current: HotKey,
    current_id: u32,
}

impl HotkeyController {
    pub fn new(preset_index: usize) -> anyhow::Result<Self> {
        let manager = GlobalHotKeyManager::new().map_err(|e| anyhow::anyhow!("Менеджер горячих клавиш: {e}"))?;
        let preset = PRESETS.get(preset_index).unwrap_or(&PRESETS[0]);
        let hk = HotKey::new(preset.modifiers, preset.code);
        let id = hk.id();
        manager.register(hk).map_err(|e| anyhow::anyhow!("Не удалось зарегистрировать горячую клавишу: {e}"))?;
        Ok(Self { manager, current: hk, current_id: id })
    }

    pub fn set_preset(&mut self, preset_index: usize) -> anyhow::Result<()> {
        let preset = PRESETS.get(preset_index).unwrap_or(&PRESETS[0]);
        let hk = HotKey::new(preset.modifiers, preset.code);
        if hk.id() == self.current_id {
            return Ok(());
        }
        // Сначала регистрируем новую клавишу: если она занята, старая продолжает работать.
        self.manager
            .register(hk)
            .map_err(|e| anyhow::anyhow!("Не удалось зарегистрировать клавишу (возможно, занята другой программой): {e}"))?;
        // Новая зарегистрирована — снимаем старую привязку.
        let _ = self.manager.unregister(self.current);
        self.current = hk;
        self.current_id = hk.id();
        Ok(())
    }

    pub fn poll_states(&self) -> Vec<HotKeyState> {
        let mut out = Vec::new();
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.id == self.current_id {
                out.push(ev.state);
            }
        }
        out
    }
}

use global_hotkey::GlobalHotKeyEvent;
