//! Helpers kept for composer-driven agent flows.
use super::{Check, Destination, Field, Section, Shell};
use gpui::{Context, Window};

impl Shell {
    pub(in crate::shell) fn open_backend_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(window, cx);
        if self.settings.open {
            self.select_settings_destination(
                Destination {
                    section: Section::Agents,
                    field: Some(Field::AgentBackend),
                },
                window,
                cx,
            );
        }
    }

    pub(in crate::shell) fn note_agent_result(&mut self, id: &str, result: Check) {
        if result == Check::Ready {
            self.creation.clear_agent_error(id);
        }
    }
}
