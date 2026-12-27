//! The three application destinations share one navigation and focus boundary.
use super::*;
use crate::{automations, inbox, notes};

pub(super) use crate::workspace::AppView;

impl Shell {
    pub(super) fn app_view_open(&self) -> bool {
        self.active_app_view.is_some()
    }

    pub(super) fn app_view_label(&self) -> Option<&'static str> {
        self.active_app_view.map(|view| match view {
            AppView::Inbox => "Inbox",
            AppView::Notes => "Notes",
            AppView::Automations => "Automations",
        })
    }

    pub(super) fn app_title_tab(
        &self,
        view: AppView,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let active = self.active_app_view == Some(view);
        let close = active || width >= TAB_CLOSE_MIN_WIDTH;
        div()
            .id(SharedString::from(format!(
                "app-title-tab-{}",
                view.label()
            )))
            .debug_selector(move || format!("app-title-tab-{}", view.label()))
            .group("app-title-tab")
            .role(Role::Tab)
            .aria_label(view.label())
            .aria_selected(active)
            .cursor_pointer()
            .w(px(width))
            .h(px(TITLE_BAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .relative()
            .child(
                title_tab_plate(active, false)
                    .text_color(content(if active { 1. } else { 0.5 }))
                    .w_full()
                    .min_w_0()
                    .when(close && width >= TAB_CLOSE_MIN_WIDTH, |d| d.pr_7())
                    .when(width < NARROW_TAB, |d| {
                        d.px(px(((width - TAB_TILE.w) / 2.).max(0.)))
                    })
                    .gap(px(TAB_TILE_GAP))
                    .group_hover("app-title-tab", |s| {
                        s.text_color(content(1.)).bg(title_tab_fill(active, true))
                    })
                    .child(mark_tile(
                        &TAB_TILE,
                        Face::Neutral,
                        icon(view.icon(), 14.).text_color(crate::tab_tile::tile_ink()),
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(TITLE_TAB_TEXT_SIZE))
                            .child(view.label()),
                    ),
            )
            .when(close, |d| {
                d.child(
                    div()
                        .id(SharedString::from(format!(
                            "close-app-tab-{}",
                            view.label()
                        )))
                        .debug_selector(move || format!("close-app-tab-{}", view.label()))
                        .role(Role::Button)
                        .aria_label(format!("Close {}", view.label()))
                        .absolute()
                        .right_1()
                        .top(px(10.))
                        .size(px(20.))
                        .rounded_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(0.)
                        .group_hover("app-title-tab", |s| s.opacity(1.))
                        .hover(|s| s.bg(content(0.1)))
                        .child(icon("close", 12.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_title_tabs(&[TitleTab::App(view)], None, window, cx);
                        })),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, _, cx| {
                    this.start_tab_drag(TitleTab::App(view), event, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(
                        MenuTarget::AppTab(view),
                        Anchor::Point(event.position),
                        window,
                        cx,
                    )
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_title_tabs(&[TitleTab::App(view)], None, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if std::mem::take(&mut this.skip_tab_click) {
                    return;
                }
                this.open_title_tab(&TitleTab::App(view), window, cx);
            }))
    }
    /// Reads how many notes the store holds for the sidebar's Notes row.
    pub(super) fn load_note_count(&mut self, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.list_notes().map(|notes| notes.len()) });
        cx.spawn(async move |this, cx| {
            let Ok(count) = work.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.note_count != Some(count) {
                    this.note_count = Some(count);
                    this.notify_sidebar(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn leave_app_views(&mut self, cx: &mut Context<Self>) {
        if self.active_app_view == Some(AppView::Notes)
            && let Some(notes) = &self.notes
        {
            notes.update(cx, |notes, cx| notes.flush(cx));
        }
        self.active_app_view = None;
        self.invalidate_chrome(cx);
    }

    pub(super) fn close_app_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_app_views(cx);
        if self.workspace.active.is_none() {
            let previous = self
                .workspace
                .project_focus
                .get(&self.workspace.project)
                .copied()
                .filter(|id| self.workspace.tab_of(*id).is_some());
            if let Some(id) = previous {
                self.activate_session(id, window, cx);
            }
        }
        self.ensure_project_session(window, cx);
        self.update_chat_visibility(cx);
        self.sync_right_panel(cx);
        self.focus_active(window, cx);
        if let Some(tab) = self.active_title_tab(cx) {
            self.remember_title_tab(tab);
        }
        self.persist(cx);
        cx.notify();
    }

    fn prepare_app_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_app_search(cx);
        self.close_preview(cx);
        self.close_menu(cx);
        if self.settings.is_some() {
            self.close_settings(window, cx);
        }
        if let Some(monos) = self.monos.clone() {
            monos.update(cx, |monos, cx| monos.close(cx));
        }
        self.navigation_revision += 1;
        self.review_focused = false;
        self.pending_composer_focus = None;
    }

    fn show_app_view(&mut self, view: AppView, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_app_view != Some(view) {
            self.leave_app_views(cx);
        }
        self.active_app_view = Some(view);
        if !self.workspace.classic_layout {
            self.remember_title_tab(TitleTab::App(view));
            self.reveal_active_tab(cx);
        }
        self.update_chat_visibility(cx);
        self.sync_right_panel(cx);
        self.invalidate_chrome(cx);
        self.focus_app_view(window, cx);
        self.persist(cx);
        cx.notify();
    }

    pub(super) fn app_view_body(&self) -> Option<AnyElement> {
        match self.active_app_view? {
            AppView::Notes => self.notes.clone().map(IntoElement::into_any_element),
            AppView::Inbox => self.inbox.clone().map(IntoElement::into_any_element),
            AppView::Automations => self.automations.clone().map(IntoElement::into_any_element),
        }
    }

    pub(super) fn focus_app_view(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let focus = match self.active_app_view {
            Some(AppView::Notes) => self.notes.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Inbox) => self.inbox.as_ref().map(|view| view.focus_handle(cx)),
            Some(AppView::Automations) => {
                self.automations.as_ref().map(|view| view.focus_handle(cx))
            }
            None => return false,
        };
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        true
    }

    pub(super) fn open_notes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        if self.notes.is_none() {
            let view = cx.new(|cx| notes::Notes::new(self.store.clone(), cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &notes::Event, window, cx| match event {
                    notes::Event::Close => this.close_app_view(window, cx),
                    notes::Event::OpenSource(id) => this.open(*id, window, cx),
                    notes::Event::AddToChat(note) => this.note_to_chat(note.clone(), window, cx),
                },
            ));
            self.app_view_events
                .push(cx.observe(&view, |this, notes, cx| {
                    if let Some(count) = notes.read(cx).count()
                        && this.note_count != Some(count)
                    {
                        this.note_count = Some(count);
                        this.notify_sidebar(cx);
                    }
                }));
            self.notes = Some(view);
        }
        if let Some(notes) = &self.notes {
            let cwd = self.workspace.project.clone();
            let projects = self.workspace.projects.clone();
            notes.update(cx, |notes, cx| {
                notes.set_appearances(self.workspace.project_appearance.clone(), cx);
                notes.set_context(cwd, projects, cx);
                notes.refresh(cx);
            });
        }
        self.show_app_view(AppView::Notes, window, cx);
    }

    pub(super) fn open_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_app_view(window, cx);
        self.ensure_background_inbox(window, cx);
        if let Some(inbox) = &self.inbox {
            inbox.update(cx, |inbox, cx| inbox.refresh(cx));
        }
        self.show_app_view(AppView::Inbox, window, cx);
    }

    pub(super) fn ensure_background_inbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inbox.is_none() {
            let projects = self.workspace.projects.iter().map(Into::into).collect();
            let cwd = self.workspace.project.clone().into();
            let view = cx.new(|cx| inbox::Inbox::new(self.store.clone(), projects, cwd, cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &inbox::Event, window, cx| match event {
                    inbox::Event::Close => this.close_app_view(window, cx),
                    inbox::Event::OpenSession(id) => this.open(*id, window, cx),
                    inbox::Event::StartSession {
                        item,
                        prompt,
                        pull_request,
                    } => {
                        this.start_inbox_session(
                            item.as_ref().clone(),
                            prompt.clone(),
                            pull_request.clone(),
                            cx,
                        );
                    }
                    inbox::Event::SwitchBranch {
                        cwd,
                        item,
                        pull_request,
                    } => this.switch_to_pull_request(
                        cwd.clone(),
                        item.as_ref().clone(),
                        pull_request.as_ref().clone(),
                        cx,
                    ),
                    inbox::Event::ItemsChanged(items) => {
                        this.inbox_automation_events(items.clone(), cx)
                    }
                },
            ));
            self.app_view_events
                .push(cx.observe(&view, |this, inbox, cx| {
                    if let Some(automations) = &this.automations {
                        let connections = inbox
                            .read(cx)
                            .connection_statuses()
                            .into_iter()
                            .map(|(provider, (connected, _))| (provider, connected))
                            .collect();
                        automations
                            .update(cx, |view, cx| view.set_trigger_connections(connections, cx));
                    }
                    this.invalidate_chrome(cx);
                    this.sync_settings(cx);
                    cx.notify();
                }));
            self.inbox = Some(view);
        }
        if let Some(inbox) = &self.inbox {
            let projects = self.workspace.projects.iter().map(Into::into).collect();
            let cwd = self.workspace.project.clone().into();
            inbox.update(cx, |inbox, cx| {
                inbox.set_appearances(self.workspace.project_appearance.clone(), cx);
                inbox.set_context(projects, cwd, cx);
            });
        }
    }

    pub(super) fn open_automations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.automation_state.service.clone() else {
            self.automation_state.open_requested = Some(self.navigation_revision);
            self.initialize_automations(cx);
            return;
        };
        self.prepare_app_view(window, cx);
        if self.automations.is_none() {
            let cwd = self.workspace.project.clone();
            let projects = self.workspace.projects.clone();
            let view = cx.new(|cx| automations::Automations::new(service, cwd, projects, cx));
            view.update(cx, |view, cx| view.set_database(self.store.clone(), cx));
            self.app_view_events.push(cx.subscribe_in(
                &view,
                window,
                |this, _, event: &automations::Event, window, cx| match event {
                    automations::Event::Close => this.close_app_view(window, cx),
                    automations::Event::Launch(run) => {
                        this.launch_automation(run.as_ref().clone(), true, cx)
                    }
                    automations::Event::OpenSession(id) => {
                        let native = locked(&this.store)
                            .ok()
                            .and_then(|store| store.resolve_existing_session_id(id));
                        if let Some(id) = native {
                            this.open(id, window, cx);
                        }
                    }
                },
            ));
            self.automations = Some(view);
        }
        if let Some(view) = &self.automations {
            let cwd = self.workspace.project.clone();
            let projects = self.workspace.projects.clone();
            view.update(cx, |view, cx| {
                view.set_appearances(self.workspace.project_appearance.clone(), cx);
                let connections = self
                    .inbox
                    .as_ref()
                    .map(|inbox| inbox.read(cx).connection_statuses())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(provider, (connected, _))| (provider, connected))
                    .collect();
                view.set_trigger_connections(connections, cx);
                view.set_context(cwd, projects, cx);
                view.refresh(cx);
            });
        }
        self.show_app_view(AppView::Automations, window, cx);
    }

    fn note_to_chat(
        &mut self,
        note: monocode_core::notes::Note,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = note
            .source_cwd
            .clone()
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| self.workspace.project.clone());
        let choice = self.new_chat_choice(&cwd);
        let kind = choice.kind;
        let store = self.store.clone();
        let settings = monocode_core::agent::Settings {
            model: choice.model,
            effort: crate::conversation::preferred_effort(kind.id(), cx),
            access: self
                .workspace
                .preferences
                .default_access
                .as_deref()
                .map(monocode_core::agent::AccessMode::from_id)
                .unwrap_or_default(),
            account: crate::accounts::get(cx)
                .map(|accounts| accounts.read(cx).selected(kind, &cwd))
                .unwrap_or_default(),
            ..Default::default()
        };
        self.leave_app_views(cx);
        self.navigation_revision += 1;
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            let store = locked(&store)?;
            let mut summary = store.create(kind.id(), &cwd)?;
            if !note.title.trim().is_empty() {
                store.title(summary.id, &note.title)?;
                summary.title = note.title.clone();
            }
            store.save_agent_settings(summary.id, &settings)?;
            Ok::<_, String>((summary, settings, note))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((summary, settings, note)) => {
                    let id = summary.id;
                    this.add(summary, cx);
                    this.sessions[&id].update(cx, |view, cx| {
                        view.seed_new_settings(settings, cx);
                        view.input.update(cx, |input, cx| {
                            input.set_text(format!("@note/{} ", note.slug), cx)
                        });
                    });
                    if this.navigation_revision == revision {
                        this.activate_session(id, window, cx);
                    }
                    this.persist(cx);
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
        self.update_chat_visibility(cx);
        self.focus_active(window, cx);
    }

    fn start_inbox_session(
        &mut self,
        item: monocode_core::inbox::Item,
        prompt: String,
        pull_request: Option<Box<monocode_core::inbox::Details>>,
        cx: &mut Context<Self>,
    ) {
        let cwd = if item.project_path.is_empty() {
            self.workspace.project.clone()
        } else {
            item.project_path.clone()
        };
        let choice = self.new_chat_choice(&cwd);
        let kind = choice.kind;
        let settings = monocode_core::agent::Settings {
            model: choice.model,
            effort: crate::conversation::preferred_effort(kind.id(), cx),
            access: self
                .workspace
                .preferences
                .default_access
                .as_deref()
                .map(monocode_core::agent::AccessMode::from_id)
                .unwrap_or_default(),
            account: crate::accounts::get(cx)
                .map(|accounts| accounts.read(cx).selected(kind, &cwd))
                .unwrap_or_default(),
            ..Default::default()
        };
        let store = self.store.clone();
        self.navigation_revision += 1;
        let revision = self.navigation_revision;
        let work = cx.background_executor().spawn(async move {
            let details = pull_request.as_deref();
            create_inbox_session(&store, kind.id(), &cwd, &item, details, settings)
                .map(|(summary, settings)| (summary, settings, prompt))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(inbox) = &this.inbox {
                    inbox.update(cx, |inbox, cx| inbox.started(cx));
                }
            });
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((summary, settings, prompt)) => {
                    let id = summary.id;
                    this.add(summary, cx);
                    this.sessions[&id]
                        .update(cx, |view, cx| view.quick_submit(prompt, settings, cx));
                    if this.navigation_revision == revision {
                        this.activate_session(id, window, cx);
                    }
                    this.persist(cx);
                }
                Err(error) => {
                    this.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Check out a pull request's source branch in the project folder itself.
    fn switch_to_pull_request(
        &mut self,
        cwd: std::path::PathBuf,
        item: monocode_core::inbox::Item,
        details: monocode_core::inbox::Details,
        cx: &mut Context<Self>,
    ) {
        let folder = cwd.to_string_lossy().into_owned();
        let sessions = move |this: &Self, cx: &App| {
            this.sessions
                .iter()
                .filter(|(id, _)| {
                    let copy = this.session_working_copy(**id, cx);
                    monocode_core::files::is_equal_or_inside(copy, &folder)
                })
                .map(|(_, view)| view.clone())
                .collect::<Vec<_>>()
        };
        // Like the composer's branch picker: not under a running turn.
        let busy = sessions(self, cx).iter().any(|view| view.read(cx).busy);
        let store = self.store.clone();
        let work = cx.background_executor().spawn({
            let cwd = cwd.clone();
            async move {
                if busy {
                    return Err("A session is working in this project folder. Stop it or let it finish, then switch the branch.".to_owned());
                }
                if !cwd.is_dir() {
                    return Err("Choose a project folder before switching to this branch".into());
                }
                let data_dir = locked(&store)?.data_dir().map(Into::into);
                let service = monocode_core::inbox::Service {
                    data_dir: data_dir.unwrap_or_default(),
                    cwd,
                };
                service.switch_to_pull_request(&item, &details)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                let notice = result.as_ref().ok().map(|branch| {
                    let name = cwd.file_name().unwrap_or(cwd.as_os_str());
                    format!("{} is now on {branch}.", name.to_string_lossy())
                });
                if let Some(inbox) = &this.inbox {
                    inbox.update(cx, |inbox, cx| inbox.switched(notice, cx));
                }
                match result {
                    Ok(_) => {
                        this.git.update(cx, |git, cx| git.changed(cx));
                        for view in sessions(this, cx) {
                            view.update(cx, |view, cx| view.refresh_git(cx));
                        }
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// The session for an Inbox item, on the source branch of `pull_request`.
fn create_inbox_session(
    store: &Database,
    provider: &str,
    cwd: &str,
    item: &monocode_core::inbox::Item,
    pull_request: Option<&monocode_core::inbox::Details>,
    mut settings: monocode_core::agent::Settings,
) -> Result<(Session, monocode_core::agent::Settings), String> {
    if let Some(details) = pull_request {
        let data_dir = locked(store)?.data_dir().map(Into::into);
        let service = monocode_core::inbox::Service {
            data_dir: data_dir.unwrap_or_default(),
            cwd: cwd.into(),
        };
        let path = service.pull_request_worktree(item, details)?;
        let same = std::fs::canonicalize(&path).ok() == std::fs::canonicalize(cwd).ok();
        settings.worktree_cwd = (!same).then_some(path);
    }
    if !std::path::Path::new(cwd).is_dir() {
        return Err("Choose a project folder before starting work on this item".into());
    }
    let store = locked(store)?;
    let mut summary = store.create(provider, cwd)?;
    summary.title = format!("{} · {}", item.reference(), item.title);
    summary.work_item = Some(item.work_item());
    store.title(summary.id, &summary.title)?;
    store.set_work_item(summary.id, summary.work_item.as_ref())?;
    store.save_agent_settings(summary.id, &settings)?;
    Ok((summary, settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use monocode_core::inbox::{Details, Item};
    use std::path::Path;

    #[gpui::test]
    fn a_pull_request_session_runs_on_the_source_branch_or_is_not_created(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "monocode-pull-request-session-{}",
            monocode_core::mono::new_id(),
        ));
        std::fs::create_dir_all(&root).unwrap();
        let git = |cwd: &Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{error}");
        };
        let project = root.join("project");
        git(&root, &["init", "--bare", "remote.git"]);
        git(&root, &["init", "-b", "here", "project"]);
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git(&project, &["config", key, value]);
        }
        git(&project, &["commit", "--allow-empty", "-m", "Base"]);
        // The address leads to the local repository.
        let url = "https://bitbucket.org/acme/app.git";
        let rewrite = format!("url.{}.insteadOf", root.join("remote.git").display());
        git(&project, &["config", &rewrite, url]);
        git(&project, &["remote", "add", "origin", url]);
        git(&project, &["push", "origin", "here", "here:topic"]);

        let (window, _, _) = crate::shell::tests::window(cx);
        let store = window
            .read_with(cx, |shell, _| shell.store.clone())
            .unwrap();
        let sessions = || locked(&store).unwrap().sessions().unwrap().len();
        let before = sessions();
        let cwd = project.to_string_lossy().into_owned();
        let item = Item {
            provider: "bitbucket".into(),
            kind: "pr".into(),
            number: 7,
            repo: "acme/app".into(),
            project_path: cwd.clone(),
            ..Default::default()
        };
        let details = |branch: &str, fork: bool| Details {
            head_ref_name: branch.into(),
            fork,
            ..Default::default()
        };

        for (branch, fork, message) in [
            ("topic", true, "comes from a fork"),
            ("gone", false, "Could not fetch"),
        ] {
            window
                .update(cx, |shell, _, cx| {
                    shell.error = None;
                    let details = Some(Box::new(details(branch, fork)));
                    shell.start_inbox_session(item.clone(), "Discuss".into(), details, cx);
                })
                .unwrap();
            cx.run_until_parked();
            let error = window
                .read_with(cx, |shell, _| shell.error.clone())
                .unwrap();
            assert!(error.unwrap().contains(message));
            assert_eq!(sessions(), before, "no half-created session");
        }

        // Created directly: submitting would start a real provider.
        let create = |branch: &str| {
            let details = details(branch, false);
            let settings = Default::default();
            let (session, settings) =
                create_inbox_session(&store, "claude", &cwd, &item, Some(&details), settings)
                    .unwrap();
            let saved = locked(&store).unwrap().agent_settings(session.id).unwrap();
            assert_eq!(saved.unwrap().worktree_cwd, settings.worktree_cwd);
            assert_eq!(session.cwd, cwd);
            settings.worktree_cwd
        };
        let topic = create("topic").unwrap();
        assert_eq!(
            monocode_core::git::snapshot(Path::new(&topic))
                .unwrap()
                .current
                .as_deref(),
            Some("topic")
        );
        assert_eq!(create("here"), None, "the project has it checked out");

        // Switching the project itself waits for a session that works in it.
        git(&project, &["push", "origin", "here:other"]);
        let (session, _) =
            create_inbox_session(&store, "claude", &cwd, &item, None, Default::default()).unwrap();
        let mut switch = |busy: bool| {
            window
                .update(cx, |shell, _, cx| {
                    shell.error = None;
                    if !shell.sessions.contains_key(&session.id) {
                        shell.add(session.clone(), cx);
                    }
                    let view = shell.ensure_session(session.id, cx).unwrap();
                    view.update(cx, |view, _| view.busy = busy);
                    let details = details("other", false);
                    shell.switch_to_pull_request(project.clone(), item.clone(), details, cx);
                })
                .unwrap();
            cx.run_until_parked();
            let error = window
                .read_with(cx, |shell, _| shell.error.clone())
                .unwrap();
            let current = monocode_core::git::snapshot(&project).unwrap().current;
            (error, current.unwrap())
        };
        let (error, current) = switch(true);
        assert!(error.unwrap().contains("A session is working"));
        assert_eq!(current, "here");
        assert_eq!(switch(false), (None, "other".into()));
        let _ = std::fs::remove_dir_all(root);
    }
}
