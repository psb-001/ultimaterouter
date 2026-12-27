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
            s.model_changes
                .get(agent.spec.id)
                .is_some_and(|c| !c.is_empty()),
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
    dirty: bool,
    k: &Kit,
    t: &KumoTokens,
) -> El {
    let id = agent.spec.id;
    let selected = selected == Some(id);
    let status = if dirty {
        "Unsaved"
    } else if !agent.installed && agent.configured_for_ur {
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

fn batch_primary<'a>(s: &'a AppState, agent: &'a AgentRowView) -> Option<&'a str> {
    let id = agent.spec.id;
    let changes = s.model_changes.get(id);
    let saved = s.saved_agent_target(id);
    let mut remaining = agent
        .models
        .iter()
        .filter(|m| !changes.is_some_and(|c| c.removed.contains(m)));
    changes
        .and_then(|c| c.added.last())
        .or_else(|| remaining.clone().find(|m| Some(m.as_str()) == saved))
        .or_else(|| remaining.next())
        .map(String::as_str)
}

fn model_list(
    s: &AppState,
    agent: &AgentRowView,
    k: &Kit,
    t: &KumoTokens,
    providers: &[ConfiguredModelProvider],
) -> El {
    let id = agent.spec.id;
    let empty = ur_agents::ModelChanges::default();
    let changes = s.model_changes.get(id).unwrap_or(&empty);
    let mut groups = std::collections::BTreeMap::<&str, Vec<&String>>::new();
    for target in agent.models.iter().chain(&changes.added) {
        if let Some((p, _)) = target.split_once('/') {
            groups.entry(p).or_default().push(target);
        }
    }
    let remaining = agent
        .models
        .iter()
        .filter(|m| !changes.removed.contains(m))
        .collect::<Vec<_>>();
    let count = remaining.len() + changes.added.len();
    let mut body = col().key("agent-inventory").w_full().gap(6.0);
    if agent.live_route {
        body = body.child(
            text("Live routing is on. All models use one destination until you save the list.")
                .font(ty::SECONDARY_MEDIUM)
                .color(t.brand_text)
                .wrap(),
        );
    }
    if groups.is_empty() {
        return body.child(
            text("Choose models from one or more providers, then save them together.")
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap(),
        );
    }
    let title = if count == 1 {
        "1 model".to_owned()
    } else {
        format!("{count} models")
    };
    body = body.child(text(title).font(ty::SECONDARY_MEDIUM).color(t.text_subtle));
    let mut list = col()
        .w_full()
        .gap(6.0)
        .max_h(244.0)
        .scroll(ScrollSpec::default())
        .key(format!("model-scroll-{id}"));
    for (provider, models) in groups {
        let name = providers
            .iter()
            .find(|p| p.id == provider)
            .map_or(provider, |p| p.name.as_str());
        let mut group = col()
            .w_full()
            .radius(k.radius.md)
            .border(1.0, t.hairline)
            .child(
                row()
                    .items_center()
                    .gap(7.0)
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .fill(t.tint)
                    .child(crate::components::provider_icon_el(
                        k, t, provider, name, 18.0,
                    ))
                    .child(text(name).font(ty::SECONDARY_SEMIBOLD).color(t.text_strong)),
            );
        for target in models {
            let (_, model) = target.split_once('/').unwrap();
            let (model, effort) = split_effort(provider, model);
            let added = changes.added.contains(target);
            let removed = changes.removed.contains(target);
            let mut line = row()
                .key(format!("listed-{target}"))
                .items_center()
                .w_full()
                .px(10.0)
                .gap(8.0)
                .min_h(34.0)
                .child(
                    text(model)
                        .font(ty::SECONDARY)
                        .color(if removed {
                            t.text_subtle
                        } else {
                            t.text_strong
                        })
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                );
            if let Some(level) = effort {
                line = line.child(
                    text(format!("Effort · {level}"))
                        .font(ty::CAPTION)
                        .color(t.text_subtle),
                );
            }
            if added || removed {
                line = line.child(
                    text(if added { "New" } else { "Removing" })
                        .font(ty::CAPTION)
                        .color(t.brand_text),
                );
            }
            if !s.agent_setup_pending {
                let value = target.clone();
                line = line.child(kumo_ghost_button(
                    k,
                    t,
                    format!("toggle-{target}"),
                    if removed || added { "Undo" } else { "Remove" },
                    ButtonSize::Sm,
                    move |st: &mut AppState| {
                        let edit = st.model_changes.entry(id.to_owned()).or_default();
                        if added {
                            edit.added.retain(|m| m != &value);
                        } else if removed {
                            edit.removed.retain(|m| m != &value);
                        } else {
                            edit.removed.push(value.clone());
                        }
                        st.agent_setup_feedback = None;
                    },
                ));
            }
            group = group.child(line);
        }
        list = list.child(group);
    }
    body = body.child(list);
    if (!changes.is_empty() || agent.live_route) && !s.agent_setup_pending {
        let mut actions = row().items_center().gap(8.0);
        if let Some(primary) = batch_primary(s, agent) {
            let primary = primary.to_owned();
            actions = actions.child(kumo_primary_button(
                k,
                t,
                "agent-save",
                if changes.is_empty() {
                    "Use model list"
                } else {
                    "Save changes"
                },
                ButtonSize::Base,
                move |st: &mut AppState| st.setup_agent_model(id, &primary, false),
            ));
        } else {
            actions = actions.child(
                text("Keep at least one model.")
                    .font(ty::SECONDARY)
                    .color(t.text_subtle),
            );
        }
        if !changes.is_empty() {
            actions = actions.child(kumo_ghost_button(
                k,
                t,
                "discard-model-changes",
                "Discard",
                ButtonSize::Sm,
                move |st: &mut AppState| {
                    st.model_changes.remove(id);
                    st.agent_setup_feedback = None;
                },
            ));
        }
        body = body.child(actions);
    }
    body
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

    let multi = ur_agents::has_model_list(id);
    if let Some(saved) = s.saved_agent_target(id)
        && (!multi || agent.models.is_empty())
    {
        let mut saved_row = row()
            .key("agent-saved-setup")
            .items_center()
            .w_full()
            .gap(8.0)
            .child(
                text(format!("Last saved: {saved}"))
                    .font(ty::CAPTION)
                    .color(t.text_subtle)
                    .min_w(0.0)
                    .shrink()
                    .truncate(),
            );
        if id == "pi"
            && agent.installed
            && let Ok(snippet) = generate_agent_snippet(
                id,
                &s.gateway_base_url(),
                "ur-local-key",
                Some(if agent.detected_model.as_deref() == Some("ur-live-pi") {
                    "ur-live-pi"
                } else {
                    saved
                }),
            )
            && let Some(command) = snippet.launch_command.as_deref()
        {
            saved_row = saved_row.child(copy_button(
                s,
                k,
                t,
                "agent-copy-saved-launch",
                "Copy Pi launch command",
                command,
            ));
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
    let target =
        provider.and_then(|p| setup_target(p, s.agent_model_selection.model_id.as_deref()?));
    let last = &s.last_saved_agent_model;
    let reusable_target = providers
        .iter()
        .find(|p| Some(p.id.as_str()) == last.provider_id.as_deref())
        .and_then(|p| setup_target(p, last.model_id.as_deref()?));

    if multi {
        body = body.child(model_list(s, agent, k, t, &providers));
        if !providers.is_empty() {
            body = body.child(
                text("Add models")
                    .font(ty::SECONDARY_SEMIBOLD)
                    .color(t.text_strong)
                    .pt(6.0),
            );
        }
    }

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
        if let (Some(p), Some(selected)) = (provider, s.agent_model_selection.model_id.as_deref()) {
            let (model, effort) = split_effort(&p.id, selected);
            let levels = effort_levels(&p.id, model);
            let mut details = row()
                .key("agent-model-details")
                .items_center()
                .w_full()
                .gap(8.0);
            if !levels.is_empty() {
                let options: Vec<_> = std::iter::once(ComboboxOption::new("default", "Inherit"))
                    .chain(
                        levels
                            .iter()
                            .map(|&level| ComboboxOption::new(level, level)),
                    )
                    .collect();
                let base = model.to_owned();
                details = details.child(text("Effort").font(ty::SECONDARY)).child(
                    Combobox::new(
                        "agent-effort",
                        &s.agent_effort_picker,
                        &options,
                        |st: &mut AppState| &mut st.agent_effort_picker,
                    )
                    .label("Reasoning effort")
                    .current(Some(effort.unwrap_or("default")))
                    .disabled(selecting)
                    .on_choose(move |st: &mut AppState, choice, _| {
                        st.agent_model_selection.model_id = Some(if choice == "default" {
                            base.clone()
                        } else {
                            format!("{base}({choice})")
                        });
                        st.agent_setup_feedback = None;
                    })
                    .build(k, layer),
                );
            }
            body = body.child(
                details.child(
                    text(limit_label(&p.id, model))
                        .key("agent-limits")
                        .font(ty::SECONDARY)
                        .color(t.text_subtle)
                        .wrap(),
                ),
            );
        }
        let mut actions = row().key("agent-setup-actions").items_center().gap(6.0);

        if let Some(target) = target.as_deref()
            && agent.spec.supports_auto_patch
            && !s.agent_setup_pending
        {
            let model = target.to_string();
            if multi {
                if agent.models.contains(&model)
                    || s.model_changes
                        .get(id)
                        .is_some_and(|c| c.added.contains(&model))
                {
                    actions = actions.child(
                        text("Already in list")
                            .font(ty::SECONDARY)
                            .color(t.text_subtle),
                    );
                } else {
                    actions = actions.child(kumo_secondary_button(
                        k,
                        t,
                        "agent-stage",
                        "Add to list",
                        ButtonSize::Base,
                        move |st: &mut AppState| {
                            st.select_agent(id);
                            let changes = st.model_changes.entry(id.to_string()).or_default();
                            if !changes.added.contains(&model) {
                                changes.added.push(model.clone());
                            }
                            st.agent_model_picker = Default::default();
                            st.agent_effort_picker = Default::default();
                            st.agent_setup_feedback = None;
                        },
                    ));
                }
            } else {
                actions = actions.child(kumo_primary_button(
                    k,
                    t,
                    "agent-save",
                    "Save setup",
                    ButtonSize::Base,
                    move |st: &mut AppState| st.setup_agent_model(id, &model, false),
                ));
            }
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
        let mut tests = row().key("model-tests").gap(6.0).items_center();
        if let Some(cancel) = s.probe_cancel.clone() {
            tests = tests.child(kumo_ghost_button(
                k,
                t,
                "stop-probes",
                "Stop after current",
                ButtonSize::Sm,
                move |_: &mut AppState| cancel.store(true, std::sync::atomic::Ordering::Relaxed),
            ));
        } else if let Some(first) = s.probe_confirm.first() {
            let count = s.probe_confirm.len();
            let label = if count == 1 {
                first.as_str()
            } else {
                first.split('/').next().unwrap_or_default()
            };
            body = body.child(
                text(format!(
                    "{label}: {count} live request(s). May spend credits or hit rate limits."
                ))
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap(),
            );
            tests = tests
                .child(kumo_primary_button(
                    k,
                    t,
                    "confirm-probes",
                    "Run tests",
                    ButtonSize::Sm,
                    |st: &mut AppState| st.start_model_probes(),
                ))
                .child(kumo_ghost_button(
                    k,
                    t,
                    "cancel-probes",
                    "Cancel",
                    ButtonSize::Sm,
                    |st: &mut AppState| st.probe_confirm.clear(),
                ));
        } else if let Some(p) = provider {
            if let Some(model) = target.clone() {
                tests = tests.child(kumo_ghost_button(
                    k,
                    t,
                    "test-model",
                    "Test model",
                    ButtonSize::Sm,
                    move |st: &mut AppState| st.probe_confirm = vec![model.clone()],
                ));
            }
            let all: Vec<_> = p
                .models
                .iter()
                .filter(|m| *m != "auto" && !(p.id == "mel" && m.starts_with("auto-")))
                .filter_map(|m| p.target(m))
                .collect();
            if !all.is_empty() {
                tests = tests.child(kumo_ghost_button(
                    k,
                    t,
                    "test-all-models",
                    "Test all",
                    ButtonSize::Sm,
                    move |st: &mut AppState| st.probe_confirm = all.clone(),
                ));
            }
        }
        if s.probe_total > 0 {
            let result = target
                .as_ref()
                .and_then(|m| s.probe_results.get(m))
                .copied()
                .unwrap_or("");
            body = body.child(
                text(format!(
                    "{} · {}/{} checked · {} passed   {}",
                    s.probe_status, s.probe_done, s.probe_total, s.probe_ok, result
                ))
                .key("probe-summary")
                .font(ty::SECONDARY)
                .color(t.text_subtle)
                .wrap(),
            );
        }
        body = body.child(tests);
    }

    if !multi && reusable_target.is_some() && reusable_target != target && !s.agent_setup_pending {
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
        if !multi && result.tone == StatusTone::Success {
            body = body.child(
                text("Select another agent to reuse this model.")
                    .key("agent-reuse-hint")
                    .font(ty::SECONDARY)
                    .color(t.text_subtle)
                    .wrap(),
            );
            if id != "pi"
                && let Some(launch) = agent.spec.launch_command
            {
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
        if matches!(id, "pi" | "opencode" | "codex" | "claude-code")
            && !s.agent_setup_pending
            && s.model_changes.get(id).is_none_or(|c| c.is_empty())
            && let Some(model) = target.clone()
        {
            body = body
                .child(
                    text("Live routing overrides every model selection in this agent.")
                        .font(ty::SECONDARY)
                        .color(t.text_subtle)
                        .wrap(),
                )
                .child(row().child(kumo_secondary_button(
                    k,
                    t,
                    "agent-save-live",
                    "Use live route",
                    ButtonSize::Sm,
                    move |st: &mut AppState| st.setup_agent_route(id, &model, false, true),
                )));
        }
        if id == "pi"
            && let Some(saved) = s.saved_agent_target(id)
            && !agent.models.is_empty()
            && let Ok(snippet) =
                generate_agent_snippet(id, &s.gateway_base_url(), "ur-local-key", Some(saved))
            && let Some(cmd) = snippet.launch_command.as_deref()
        {
            body = body.child(row().child(copy_button(
                s,
                k,
                t,
                "agent-copy-saved-launch",
                "Copy Pi launch command",
                cmd,
            )));
        }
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

fn codex_metadata(model: &str) -> Option<&'static serde_json::Value> {
    static CACHE: std::sync::LazyLock<Option<serde_json::Value>> = std::sync::LazyLock::new(|| {
        let home = std::env::var_os("CODEX_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| dirs::home_dir().map(|p| p.join(".codex")))?;
        serde_json::from_slice(&std::fs::read(home.join("models_cache.json")).ok()?).ok()
    });
    CACHE
        .as_ref()?
        .get("models")?
        .as_array()?
        .iter()
        .find(|m| m["slug"] == model)
}

fn limit_label(provider: &str, model: &str) -> String {
    if provider == "mel" {
        if model == "auto" || model.starts_with("auto-") {
            return "Mel chooses a model for each turn".into();
        }
        if let Some((maker, _, context)) = ur_providers::catalog::mel_models().get(model) {
            return format!(
                "{maker} · Context {} · Access depends on your Mel plan",
                crate::state::format_u64_commas(*context)
            );
        }
    }
    if provider == "codex"
        && let Some(n) = codex_metadata(model).and_then(|m| m["context_window"].as_u64())
    {
        return format!(
            "Context {} · Output unknown",
            crate::state::format_u64_commas(n)
        );
    }
    use std::{collections::HashMap, sync::LazyLock};
    static LIMITS: LazyLock<HashMap<String, [Option<u64>; 3]>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../model-limits.json")).expect("valid models.dev limits")
    });
    let Some([context, input, output]) = LIMITS.get(&format!("{provider}/{model}")) else {
        return "Context and output limits unknown".into();
    };
    let display = |v: &Option<u64>| {
        v.map(crate::state::format_u64_commas)
            .unwrap_or_else(|| "unknown".into())
    };
    let mut label = format!("Context {}", display(context));
    if input.is_some() {
        label.push_str(&format!(" · Input {}", display(input)));
    }
    format!("{label} · Output {}", display(output))
}

fn effort_levels(provider: &str, model: &str) -> Vec<&'static str> {
    if provider == "codex"
        && let Some(levels) =
            codex_metadata(model).and_then(|m| m["supported_reasoning_levels"].as_array())
    {
        return levels
            .iter()
            .filter_map(|v| v["effort"].as_str())
            .filter(|v| matches!(*v, "low" | "medium" | "high" | "xhigh" | "max" | "ultra"))
            .collect();
    }
    if provider == "mel" && ur_providers::catalog::mel_models().contains_key(model) {
        if model.starts_with("gpt-6")
            || model.starts_with("gpt-5.6")
            || matches!(
                model,
                "gpt-5.5"
                    | "gpt-5.4"
                    | "gpt-5.4-mini"
                    | "gpt-5.4-nano"
                    | "gpt-5.3-codex"
                    | "gpt-5.2-codex"
                    | "gpt-5.2"
                    | "gpt-5.1-codex-max"
            )
        {
            return vec!["low", "medium", "high", "xhigh"];
        }
        if model.starts_with("gpt-5")
            || model.starts_with("gpt-oss-")
            || matches!(model, "grok-4.5" | "grok-4.3")
        {
            return vec!["low", "medium", "high"];
        }
    }
    if !matches!(provider, "openai" | "codex" | "chatgpt") {
        return vec!["none", "low", "medium", "high", "xhigh", "max", "ultra"];
    }
    let levels: &[&str] = match model {
        "gpt-5.2" | "gpt-5.3-codex" | "gpt-5.4" | "gpt-5.5" => &["low", "medium", "high", "xhigh"],
        "gpt-5" | "gpt-5-mini" | "gpt-5-nano" | "gpt-5.1" | "o3" | "o3-mini" | "o4-mini" => {
            &["low", "medium", "high"]
        }
        "gpt-6.3-astra" | "gpt-6.2-astra" | "gpt-6.2-sol" => &["low", "medium", "high", "xhigh"],
        _ => &["none", "low", "medium", "high", "xhigh", "max", "ultra"],
    };
    levels.to_vec()
}

fn split_effort<'a>(provider: &str, selected: &'a str) -> (&'a str, Option<&'a str>) {
    if let Some((base, level)) = selected.strip_suffix(')').and_then(|s| s.rsplit_once('('))
        && effort_levels(provider, base).contains(&level)
    {
        return (base, Some(level));
    }
    (selected, None)
}

pub(crate) fn setup_target(p: &ConfiguredModelProvider, selected: &str) -> Option<String> {
    let (base, _) = split_effort(&p.id, selected);
    p.target(base).map(|_| format!("{}/{selected}", p.id))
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
        .map(|id| {
            let status = provider
                .and_then(|p| s.probe_results.get(&format!("{}/{id}", p.id)))
                .copied()
                .unwrap_or("");
            if provider.is_some_and(|p| p.id == "mel") {
                if let Some(label) = match id.as_str() {
                    "auto" => Some("Auto · Let Mel choose"),
                    "auto-balanced" => Some("Auto · Balanced"),
                    "auto-cost-efficient" => Some("Auto · Cost-efficient"),
                    "auto-genius" => Some("Auto · Genius"),
                    "auto-open-weights" => Some("Auto · Open-weights"),
                    _ => None,
                } {
                    return ComboboxOption::new(id, label).detail(status);
                }
                if let Some((maker, name, _)) = ur_providers::catalog::mel_models().get(id) {
                    return ComboboxOption::new(id, format!("{maker} · {name}"))
                        .detail(format!("{status} {id}"));
                }
            }
            ComboboxOption::new(id, id).detail(status)
        })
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
        .map(|id| provider.map_or(id, |p| split_effort(&p.id, id).0))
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
            st.agent_effort_picker = Default::default();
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
    let target = if s.model_changes.get(id).is_some_and(|c| !c.is_empty()) {
        batch_primary(s, agent)
    } else {
        target
    };
    let mut body = col().w_full().gap(8.0);
    if target.is_none() && agent.spec.supports_auto_patch {
        return body.child(
            text("Choose a provider and model to preview setup.")
                .font(ty::CAPTION)
                .color(t.text_subtle),
        );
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
    fn mel_picker_keeps_catalog_ids_and_respects_allowlists() {
        let mut account = ur_core::ProviderAccountConfig {
            provider_id: "mel".into(),
            enabled: true,
            ..Default::default()
        };
        let list = configured_model_providers(&[account.clone()], |_| None);
        let mel = &list[0];
        assert_eq!(mel.models.len(), 187);
        assert!(effort_levels("mel", "gpt-6.2-sol").contains(&"xhigh"));
        assert!(effort_levels("mel", "auto").contains(&"high"));
        assert!(effort_levels("workbuddy", "kimi-k3").contains(&"xhigh"));
        assert_eq!(
            split_effort("mel", "gpt-6.2-sol(xhigh)"),
            ("gpt-6.2-sol", Some("xhigh"))
        );
        assert_eq!(mel.models[0], "auto");
        assert!(mel.models.iter().any(|m| m == "gpt-6.2-sol"));
        assert_eq!(
            setup_target(mel, "deepseek-flash").as_deref(),
            Some("mel/deepseek-flash")
        );
        assert!(limit_label("mel", "deepseek-flash").contains("1,048,576"));
        account.models = vec!["kimi-k3".into()];
        let restricted = configured_model_providers(&[account], |_| None);
        assert_eq!(restricted[0].models, ["kimi-k3"]);
    }

    #[test]
    fn effort_targets_validate_base_and_preserve_limits() {
        let p = ConfiguredModelProvider {
            id: "openai".into(),
            name: "OpenAI".into(),
            models: vec!["gpt-5.4".into()],
            accepts_custom_model: false,
        };
        assert_eq!(
            setup_target(&p, "gpt-5.4(high)").as_deref(),
            Some("openai/gpt-5.4(high)")
        );
        assert!(setup_target(&p, "gpt-5.4(ultra)").is_none());
        assert!(setup_target(&p, "gpt-5.2(high)").is_none());
        assert!(limit_label("openai", "gpt-5.4").contains("Output 128,000"));
        assert!(limit_label("unknown", "gpt-5.4").contains("unknown"));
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
            rt.click("test-all-models");
            rt.frame(0.0);
            assert!(rx.try_recv().is_err());
            rt.click("confirm-probes");
            rt.frame(0.0);
            let BackendCommand::ProbeModels { targets, cancel } = rx.try_recv().unwrap() else {
                panic!("expected model checks")
            };
            assert_eq!(
                targets,
                ["custom-test/qwen/coder", "custom-test/another-model"]
            );
            rt.click("stop-probes");
            assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
            rt.click("agent-stage");
            rt.frame(0.0);
            assert!(rx.try_recv().is_err());
            rt.click("agent-save");

            let BackendCommand::SetupAgent {
                agent_id,
                live: false,
                changes: _,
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
    fn list_edits_can_be_undone_before_saving_multiple_providers() {
        let mut s = AppState::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        s.cmd_tx = Some(tx);
        s.select_agent("pi");
        let agent = s.agents.iter_mut().find(|a| a.spec.id == "pi").unwrap();
        agent.models = vec!["openai/first".into(), "mel/second".into()];
        s.model_changes.entry("pi".into()).or_default().added =
            vec!["groq/third".into(), "mel/fourth".into()];
        let mut rt = Runtime::new(s, render, (900.0, 780.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.click("toggle-mel/second");
        rt.frame(0.0);
        assert_eq!(rt.state.model_changes["pi"].removed, ["mel/second"]);
        rt.click("toggle-mel/second");
        rt.frame(0.0);
        assert!(rt.state.model_changes["pi"].removed.is_empty());
        rt.click("toggle-openai/first");
        rt.frame(0.0);
        assert!(rx.try_recv().is_err());
        rt.click("agent-details");
        rt.frame(0.0);
        assert!(rt.find("agent-preview").is_some());
        rt.click("agent-preview");
        let BackendCommand::SetupAgent {
            changes,
            model,
            dry_run,
            ..
        } = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert!(dry_run);
        assert_eq!(model.as_deref(), Some("mel/fourth"));
        assert_eq!(changes.added, ["groq/third", "mel/fourth"]);
        assert_eq!(changes.removed, ["openai/first"]);
        rt.update(|s, _| s.agent_setup_pending = false);
        rt.frame(0.0);
        rt.click("agent-save");
        let BackendCommand::SetupAgent { changes, model, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(changes.removed, ["openai/first"]);
        assert_eq!(changes.added, ["groq/third", "mel/fourth"]);
        assert_eq!(model.as_deref(), Some("mel/fourth"));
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
        assert!(rt.find("agent-stage").is_some());
        assert_eq!(
            rt.state.agent_model_selection.model_id.as_deref(),
            Some("kimi-k3.2-flash")
        );

        rt.click("agent-stage");
        rt.frame(0.0);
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
