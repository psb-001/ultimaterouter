//! Choose a coding agent and connect it to a model served by the gateway.

use rune::{Cursor, El, ScrollSpec, Tx, col, row, text};
use rune_kit::{Callout, CodeView, Combobox, ComboboxOption, Kit, TextInput};
use ur_agents::{ConfigFormat, generate_agent_snippet};
use ur_providers::{ConfiguredModelProvider, configured_model_providers};

use crate::components::{
    ButtonSize, StatusTone, kumo_ghost_button, kumo_primary_button, kumo_secondary_button,
    section_header,
};
use crate::state::{AgentRowView, AppState, BackendCommand, NavPage, ProviderFilterCategory};
use crate::theme::{KumoTokens, ty};

pub fn view(s: &AppState, k: &Kit, t: &KumoTokens, layer: &mut Vec<El>) -> El {
    let agents = s.filtered_agents();
    let selected = s
        .selected_agent_id
        .as_deref()
        .and_then(|id| s.agents.iter().find(|agent| agent.spec.id == id))
        .or_else(|| agents.first().copied());

    let mut list = col()
        .key("agents-list-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(3.0);
    if agents.is_empty() {
        list = list.child(
            text("No matching agents")
                .font(ty::SECONDARY)
                .color(t.text_subtle),
        );
    }
    for agent in agents {
        list = list.child(agent_row(
            agent,
            selected.map(|a| a.spec.id),
            s.agent_setup_pending,
            k,
            t,
        ));
    }
    let directory = col()
        .w(224.0)
        .min_h(0.0)
        .gap(10.0)
        .child(
            TextInput::new(&s.agent_filter)
                .label("Search agents")
                .placeholder("Search agents")
                .leading_icon(k.glyph.search)
                .clear_button()
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.agent_filter)
                .build(k)
                .key("agents-search-input"),
        )
        .child(list);
    let mut setup = col()
        .key("agent-inspector-card")
        .w_full()
        .min_w(0.0)
        .padding(16.0)
        .gap(10.0)
        .fill(t.base)
        .radius(k.radius.lg)
        .continuous_corners()
        .border(1.0, t.hairline);
    if let Some(agent) = selected {
        setup = setup.child(agent_setup(s, agent, k, t, layer));
    } else {
        setup = setup.child(text("Choose an agent").font(ty::H3).color(t.text_strong));
    }

    col()
        .key("agents-view")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(16.0)
        .child(section_header(
            k,
            t,
            "Coding agents",
            "",
            Some(kumo_secondary_button(
                k,
                t,
                "agents-rescan-btn",
                "Rescan",
                ButtonSize::Sm,
                |st: &mut AppState| st.send_cmd(BackendCommand::RefreshAll),
            )),
        ))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(16.0)
                .child(directory)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .min_h(0.0)
                        .scroll(ScrollSpec::default())
                        .child(setup),
                ),
        )
}

fn agent_row(
    agent: &AgentRowView,
    selected: Option<&str>,
    disabled: bool,
    k: &Kit,
    t: &KumoTokens,
) -> El {
    let id = agent.spec.id;
    let selected = selected == Some(id);
    let status = if !agent.installed && agent.configured_for_ur {
        "Config only"
    } else if agent.configured_for_ur {
        "Configured"
    } else if agent.installed {
        "Installed"
    } else {
        ""
    };
    let mut item = row()
        .key(format!("agent-row-{id}"))
        .role("button")
        .focusable(!disabled)
        .w_full()
        .min_h(36.0)
        .items_center()
        .gap(6.0)
        .px(9.0)
        .radius(k.radius.md)
        .fill(if selected { t.brand_tint } else { t.base })
        .hover_fill(if selected { t.brand_tint } else { t.tint })
        .focus_ring(2.0, 2.0, t.brand)
        .child(
            text(agent.spec.name)
                .font(ty::SECONDARY_MEDIUM)
                .color(if selected {
                    t.brand_text
                } else {
                    t.text_strong
                })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(text(status).font(ty::CAPTION).color(t.text_subtle));
    if !disabled {
        item = item
            .cursor(Cursor::Pointer)
            .on_press(move |st: &mut AppState, tx: &mut Tx| {
                tx.instant();
                st.select_agent(id);
            });
    }
    item
}

fn agent_setup(
    s: &AppState,
    agent: &AgentRowView,
    k: &Kit,
    t: &KumoTokens,
    layer: &mut Vec<El>,
) -> El {
    let id = agent.spec.id;
    let feedback = s
        .agent_setup_feedback
        .as_ref()
        .filter(|result| result.agent_id == id);
    let mut body = col()
        .key(format!("agent-setup-{id}"))
        .w_full()
        .gap(10.0)
        .child(
            text(agent.spec.name)
                .font(ty::H3)
                .color(t.text_strong)
                .truncate(),
        );

    if !agent.installed {
        body = body.child(
            text("Not detected on this Mac or PC")
                .key("agent-install-hint")
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap(),
        );
    }

    if let Some(saved) = s.saved_agent_target(id) {
        let mut saved_row = row().key("agent-saved-setup").items_center().w_full().gap(8.0)
            .child(text(format!("Saved: {saved}")).font(ty::CAPTION).color(t.text_subtle).min_w(0.0).shrink().truncate());
        if id == "pi" && agent.installed
            && let Ok(snippet) = generate_agent_snippet(id, &s.gateway_base_url(), "ur-local-key", Some(saved))
            && let Some(command) = snippet.launch_command.as_deref()
        {
            saved_row = saved_row.child(copy_button(s, k, t, "agent-copy-saved-launch", "Copy Pi launch command", command));
        }
        body = body.child(saved_row);
    }

    let providers = configured_model_providers(&s.config.providers, |account| {
        s.discovered_models.get(&account.id).cloned()
    });
    let provider = s
        .agent_model_selection
        .provider_id
        .as_deref()
        .and_then(|id| providers.iter().find(|p| p.id == id));
    let target = provider.and_then(|p| p.target(s.agent_model_selection.model_id.as_deref()?));
    let last = &s.last_saved_agent_model;
    let reusable_target = providers
        .iter()
        .find(|p| Some(p.id.as_str()) == last.provider_id.as_deref())
        .and_then(|p| p.target(last.model_id.as_deref()?));

    if providers.is_empty() {
        body = body
            .child(
                text("Connect a provider to choose a model.")
                    .key("agent-connect-hint")
                    .font(ty::SECONDARY)
                    .color(t.text_subtle)
                    .wrap(),
            )
            .child(
                row()
                    .key("agent-add-provider-actions")
                    .child(kumo_primary_button(
                        k,
                        t,
                        "agent-add-provider",
                        "Add provider",
                        ButtonSize::Base,
                        |st: &mut AppState| {
                            st.page = NavPage::Providers;
                            st.provider_category = ProviderFilterCategory::All;
                            st.provider_search.clear();
                        },
                    )),
            );
    } else {
        let provider_options: Vec<_> = providers
            .iter()
            .map(|p| ComboboxOption::new(&p.id, &p.name))
            .collect();
        let selecting = s.agent_setup_pending;
        let provider_field = picker_field(
            "Provider",
            Combobox::new(
                "agent-provider",
                &s.agent_provider_picker,
                &provider_options,
                |st: &mut AppState| &mut st.agent_provider_picker,
            )
            .label("Provider")
            .placeholder("Choose a provider")
            .current(provider.map(|p| p.id.as_str()))
            .disabled(selecting)
            .on_choose(move |st: &mut AppState, provider, _| {
                st.select_agent(id);
                if st.agent_model_selection.provider_id.as_deref() != Some(provider) {
                    st.agent_model_selection.provider_id = Some(provider.to_string());
                    st.agent_model_selection.model_id = None;
                    st.agent_model_picker = Default::default();
                    st.agent_setup_feedback = None;
                }
            })
            .fill()
            .build(k, layer),
            t,
        );
        body = body.child(
            row()
                .key("agent-model-controls")
                .w_full()
                .gap(10.0)
                .child(
                    col()
                        .key("agent-provider-field")
                        .grow(1.0)
                        .min_w(0.0)
                        .child(provider_field),
                )
                .child(
                    col()
                        .key("agent-model-field")
                        .grow(1.6)
                        .min_w(0.0)
                        .child(model_picker(s, provider, k, t, layer)),
                ),
        );
        let mut actions = row().key("agent-setup-actions").items_center().gap(6.0);

        if let Some(target) = target.as_deref()
            && agent.spec.supports_auto_patch
            && !s.agent_setup_pending
        {
            let model = target.to_string();
            actions = actions.child(kumo_primary_button(
                k,
                t,
                "agent-save",
                "Save setup",
                ButtonSize::Base,
                move |st: &mut AppState| st.setup_agent_model(id, &model, false),
            ));
        } else if s.agent_setup_pending {
            actions = actions.child(
                text("Saving changes…")
                    .key("agent-save-pending")
                    .font(ty::SECONDARY)
                    .color(t.text_subtle),
            );
        }
        if let Some(provider) = provider.filter(|_| !selecting) {
            let id = provider.id.clone();
            actions = actions.child(kumo_ghost_button(
                k,
                t,
                "agent-refresh-models",
                "Refresh models",
                ButtonSize::Sm,
                move |st: &mut AppState| {
                    st.send_cmd(BackendCommand::RefreshProviderModels(id.clone()))
                },
            ));
        }
        if target.is_some() || provider.is_some() || selecting {
            body = body.child(actions);
        }
    }

    if reusable_target.is_some() && reusable_target != target && !s.agent_setup_pending {
        body = body.child(row().key("agent-reuse-actions").child(kumo_ghost_button(
            k,
            t,
            "agent-reuse-model",
            "Use last saved model",
            ButtonSize::Sm,
            move |st: &mut AppState| {
                st.select_agent(id);
                st.agent_model_selection = st.last_saved_agent_model.clone();
                st.agent_setup_feedback = None;
            },
        )));
    }

    if let Some(result) = feedback {
        let callout = match result.tone {
            StatusTone::Danger => Callout::danger().title("Setup failed"),
            StatusTone::Success => Callout::success().title("Setup saved"),
            _ => Callout::info().title("Config preview"),
        };
        body = body.child(
            callout
                .description(&result.message)
                .role("status")
                .build(k)
                .key("agent-setup-feedback"),
        );
        if result.tone == StatusTone::Success {
            body = body.child(
                text("Select another agent to reuse this model.")
                    .key("agent-reuse-hint")
                    .font(ty::SECONDARY)
                    .color(t.text_subtle)
                    .wrap(),
            );
            if id != "pi" && let Some(launch) = agent.spec.launch_command {
                body = body.child(row().key("agent-launch-actions").child(copy_button(
                    s,
                    k,
                    t,
                    "agent-copy-launch",
                    "Copy launch command",
                    launch,
                )));
            }
        }
    }

    let show_details = s.agent_details_open || !agent.spec.supports_auto_patch;
    if agent.spec.supports_auto_patch {
        body = body.child(row().key("agent-details-actions").child(kumo_ghost_button(
            k,
            t,
            "agent-details",
            if show_details {
                "Hide configuration details"
            } else {
                "Configuration details"
            },
            ButtonSize::Sm,
            move |st: &mut AppState| {
                st.select_agent(id);
                st.agent_details_open = !st.agent_details_open;
            },
        )));
    }
    if show_details {
        body = body.child(details(s, agent, target.as_deref(), k, t).key("agent-details-content"));
    }
    body
}

fn picker_field(label: &str, picker: El, t: &KumoTokens) -> El {
    col()
        .w_full()
        .gap(5.0)
        .child(text(label).font(ty::SECONDARY_MEDIUM).color(t.text_strong))
        .child(picker)
}

fn model_picker(
    s: &AppState,
    provider: Option<&ConfiguredModelProvider>,
    k: &Kit,
    t: &KumoTokens,
    layer: &mut Vec<El>,
) -> El {
    let mut options: Vec<_> = provider
        .into_iter()
        .flat_map(|provider| &provider.models)
        .map(|id| ComboboxOption::new(id, id))
        .collect();
    let query = s.agent_model_picker.search().text.trim();
    if let Some(provider) = provider
        && provider.accepts_custom_model
        && provider.target(query).is_some()
        && !provider.models.iter().any(|id| id == query)
    {
        options.push(ComboboxOption::new(query, format!("Use {query}")));
    }
    let current = s
        .agent_model_selection
        .model_id
        .as_deref()
        .filter(|id| provider.is_some_and(|provider| provider.target(id).is_some()));
    picker_field(
        "Model",
        Combobox::new(
            "agent-model",
            &s.agent_model_picker,
            &options,
            |st: &mut AppState| &mut st.agent_model_picker,
        )
        .label("Model")
        .placeholder(match provider {
            None => "Choose a provider first",
            Some(provider) if provider.models.is_empty() => "Enter a model ID",
            Some(_) => "Choose a model",
        })
        .current(current)
        .current_label(current)
        .disabled(provider.is_none() || s.agent_setup_pending)
        .on_choose(|st: &mut AppState, model, _| {
            st.agent_model_selection.model_id = Some(model.to_string());
            st.agent_setup_feedback = None;
        })
        .fill()
        .build(k, layer),
        t,
    )
}

fn details(
    s: &AppState,
    agent: &AgentRowView,
    target: Option<&str>,
    k: &Kit,
    t: &KumoTokens,
) -> El {
    let id = agent.spec.id;
    let mut body = col().w_full().gap(8.0);
    if target.is_none() && agent.spec.supports_auto_patch {
        return body.child(text("Choose a provider and model to preview setup.").font(ty::CAPTION).color(t.text_subtle));
    }
    if agent.spec.supports_auto_patch
        && !s.agent_setup_pending
        && let Some(target) = target
    {
        let model = target.to_string();
        body = body.child(row().child(kumo_secondary_button(
            k,
            t,
            "agent-preview",
            "Preview file changes",
            ButtonSize::Sm,
            move |st: &mut AppState| st.setup_agent_model(id, &model, true),
        )));
    }

    let snippet = generate_agent_snippet(
        id,
        &s.gateway_base_url(),
        s.config.server.api_key.as_deref().unwrap_or("ur-local-key"),
        target,
    )
    .unwrap_or_else(|_| agent.snippet.clone());
    let preview = s
        .agent_setup_feedback
        .as_ref()
        .filter(|feedback| feedback.agent_id == id)
        .and_then(|feedback| feedback.preview.as_ref());

    if !agent.spec.supports_auto_patch || preview.is_some() {
        let content = preview.map_or(snippet.config_preview.as_str(), |patch| {
            patch.new_content.as_str()
        });
        let mut code = CodeView::new(content)
            .key("agent-config-preview")
            .max_height(225.0)
            .scroll_bar(true)
            .wrap(true);
        code = match snippet.format {
            ConfigFormat::Json => code.language("json"),
            ConfigFormat::Yaml => code.language("yaml"),
            ConfigFormat::Toml => code.language("toml"),
            _ => code,
        };
        body = body.child(code.build(k)).child(row().child(copy_button(
            s,
            k,
            t,
            "agent-copy-config",
            "Copy configuration",
            content,
        )));
    }
    if !snippet.shell_exports.is_empty() && (target.is_some() || !agent.spec.supports_auto_patch) {
        body = body.child(row().child(copy_button(
            s,
            k,
            t,
            "agent-copy-env",
            "Copy shell settings",
            &snippet.shell_exports,
        )));
    }
    body
}

fn copy_button(
    s: &AppState,
    k: &Kit,
    t: &KumoTokens,
    key: &'static str,
    label: &str,
    value: &str,
) -> El {
    let value = value.to_string();
    kumo_secondary_button(
        k,
        t,
        key,
        if s.is_copied(key) { "Copied" } else { label },
        ButtonSize::Sm,
        move |st: &mut AppState, tx: &mut Tx| {
            tx.copy(value.clone());
            st.mark_copied(key);
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{kumo_kit, kumo_tokens};
    use rune::{Cx, Env, Runtime};
    use ur_core::ProviderAccountConfig;

    fn render(s: &AppState, cx: &mut Cx<AppState>) -> El {
        let dark = s.is_dark(cx.env().system_dark);
        let mut layer = Vec::new();
        let body = view(s, kumo_kit(dark), &kumo_tokens(dark), &mut layer);
        rune_kit::root(body, layer)
    }

    fn choose_agent(rt: &mut Runtime<AppState>, id: &str) {
        rt.click(&format!("agent-row-{id}"));
        rt.frame(0.0);
        assert_eq!(rt.state.selected_agent_id.as_deref(), Some(id));
    }

    #[test]
    fn selecting_and_reusing_a_model_sends_each_agents_target() {
        for dark in [false, true] {
            let mut s = AppState::new();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            s.cmd_tx = Some(tx);
            s.config.providers = vec![
                ProviderAccountConfig {
                    provider_id: "custom-test".into(),
                    label: "Local inference".into(),
                    models: vec!["qwen/coder".into(), "another-model".into()],
                    ..Default::default()
                },
                ProviderAccountConfig {
                    provider_id: "deepseek".into(),
                    enabled: false,
                    ..Default::default()
                },
            ];
            let mut rt = Runtime::new(s, render, (728.0, 580.0), Env::new(dark, 2.0));
            rt.frame(0.0);
            choose_agent(&mut rt, "opencode");
            assert!(rt.find("agents-list-scroll").is_some());
            assert!(rt.find("agent-model-controls").is_some());
            assert!(rt.find("agent-save").is_none());
            assert!(rt.find("agent-config-preview").is_none());

            rt.click("agent-provider-value-trigger");
            rt.frame(0.0);
            assert!(rt.find("agent-provider-option-deepseek").is_none());
            rt.click("agent-provider-option-custom-test");
            rt.frame(0.0);
            assert_eq!(
                rt.state.agent_model_selection.provider_id.as_deref(),
                Some("custom-test")
            );

            rt.click("agent-model-value-trigger");
            rt.frame(0.0);
            rt.click("agent-model-option-qwen/coder");
            rt.frame(0.0);
            assert_eq!(
                rt.state.agent_model_selection.model_id.as_deref(),
                Some("qwen/coder")
            );
            assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
            rt.click("agent-save");

            let BackendCommand::SetupAgent {
                agent_id,
                dry_run,
                model,
            } = rx.try_recv().unwrap()
            else {
                panic!("Save setup did not dispatch a model");
            };
            assert_eq!(agent_id, "opencode");
            assert!(!dry_run);
            assert_eq!(model.as_deref(), Some("custom-test/qwen/coder"));

            rt.update(|st, _| {
                st.agent_setup_pending = false;
                st.remember_saved_agent_model("custom-test/qwen/coder");
            });
            choose_agent(&mut rt, "codex");
            assert_eq!(
                rt.state.agent_model_selection.model_id.as_deref(),
                Some("qwen/coder")
            );
            rt.click("agent-save");
            let BackendCommand::SetupAgent {
                agent_id, model, ..
            } = rx.try_recv().unwrap()
            else {
                panic!("Switching agents dropped the saved model");
            };
            assert_eq!(agent_id, "codex");
            assert_eq!(model.as_deref(), Some("custom-test/qwen/coder"));
            rt.update(|st, _| {
                st.agent_setup_pending = false;
            });
            rt.click("agent-model-value-trigger");
            rt.frame(0.0);
            rt.click("agent-model-option-another-model");
            rt.frame(0.0);
            assert!(rt.find("agent-reuse-model").is_some());
            choose_agent(&mut rt, "opencode");
            assert_eq!(
                rt.state.agent_model_selection.model_id.as_deref(),
                Some("qwen/coder")
            );
            choose_agent(&mut rt, "codex");
            assert_eq!(
                rt.state.agent_model_selection.model_id.as_deref(),
                Some("another-model")
            );
            rt.click("agent-reuse-model");
            rt.frame(0.0);
            assert_eq!(
                rt.state.agent_model_selection.model_id.as_deref(),
                Some("qwen/coder")
            );
        }
    }

    #[test]
    fn fresh_snapshot_shows_saved_model_and_allows_saving_again() {
        let mut s = AppState::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        s.cmd_tx = Some(tx);
        s.config.providers = vec![ProviderAccountConfig {
            provider_id: "workbuddy".into(),
            label: "WorkBuddy".into(),
            models: vec!["kimi-k3.2-flash".into()],
            ..Default::default()
        }];
        let spec = ur_agents::find_agent("pi").expect("pi spec");
        let mut row = AgentRowView::from_spec(spec, &s.gateway_base_url(), "ur-local-key");
        row.installed = true;
        row.configured_for_ur = true;
        s.agents = vec![row];
        s.saved_agent_targets
            .insert("pi".into(), "workbuddy/kimi-k3.2-flash".into());
        s.hydrate_agent_selection(Some("workbuddy/kimi-k3.2-flash"));

        let mut rt = Runtime::new(s, render, (728.0, 580.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("agent-saved-setup").is_some());
        assert!(rt.find("agent-copy-saved-launch").is_some());
        assert!(rt.find("agent-save").is_some());
        assert_eq!(
            rt.state.agent_model_selection.model_id.as_deref(),
            Some("kimi-k3.2-flash")
        );

        rt.click("agent-save");
        let BackendCommand::SetupAgent {
            agent_id, model, ..
        } = rx.try_recv().unwrap()
        else {
            panic!("Save setup did not dispatch the restored model");
        };
        assert_eq!(agent_id, "pi");
        assert_eq!(model.as_deref(), Some("workbuddy/kimi-k3.2-flash"));
    }

    #[test]
    fn no_connected_provider_has_a_clear_next_step() {
        let mut rt = Runtime::new(
            AppState::new(),
            render,
            (728.0, 580.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("agent-provider-value-trigger").is_none());
        rt.click("agent-add-provider");
        assert_eq!(rt.state.page, NavPage::Providers);
    }
}
