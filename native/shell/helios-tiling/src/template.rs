//! Workspace templates. **Code** puts the editor in the main tile on the left, the user's default browser at the top
//! of the stack and their chosen AI app below it. The controller resolves which app fills each role (the editor
//! setting or the first one installed, the browser registered for `https`, the AI app setting) and this module plans
//! the rest: which apps to start and the order that puts their windows in place. Nothing is embedded: each role is
//! the user's own app, with its own sign-ins and extensions.

use crate::layout::WindowId;
use crate::saved::app_key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Editor,
    Browser,
    Ai,
}

impl Role {
    pub const fn label(self) -> &'static str {
        match self {
            Role::Editor => "editor",
            Role::Browser => "browser",
            Role::Ai => "AI app",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Template {
    /// The workspace name layouts are saved under.
    pub id: &'static str,
    pub name: &'static str,
    /// Roles in tile order: the first is the main window.
    pub roles: &'static [Role],
}

pub const CODE: Template = Template { id: "code", name: "Code", roles: &[Role::Editor, Role::Browser, Role::Ai] };

/// Editors the Code workspace looks for when none is chosen, most specific first (file names, lower case).
pub const KNOWN_EDITORS: &[&str] = &[
    "code.exe",
    "cursor.exe",
    "windsurf.exe",
    "zed.exe",
    "code - insiders.exe",
    "devenv.exe",
    "rider64.exe",
    "idea64.exe",
    "pycharm64.exe",
    "sublime_text.exe",
    "notepad++.exe",
];

/// Whether a window's app is the app chosen for a role: the same path or AppUserModelID, or the same executable
/// file name (an app updated into a new versioned folder is still the same app).
pub fn same_app(chosen: &str, window_app: &str) -> bool {
    let (a, b) = (app_key(chosen), app_key(window_app));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || (a.ends_with(".exe") && file_name(&a) == file_name(&b))
}

fn file_name(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Roles with no open window: start these apps.
    pub launch: Vec<(Role, String)>,
    /// Roles nobody chose and nothing could be found for: say so instead of guessing.
    pub missing: Vec<Role>,
    /// The tiled windows in template order (role windows first, then the rest as they were).
    pub order: Vec<WindowId>,
}

/// Plans a template: `apps` is the app resolved for each role, `windows` the tiled windows with their apps.
pub fn plan(template: &Template, apps: &[(Role, Option<String>)], windows: &[(WindowId, String)]) -> Plan {
    let mut plan = Plan::default();
    let mut claimed = vec![false; windows.len()];
    for &role in template.roles {
        let Some(app) = apps.iter().find(|(r, _)| *r == role).and_then(|(_, a)| a.clone()).filter(|a| !a.is_empty())
        else {
            plan.missing.push(role);
            continue;
        };
        match windows.iter().enumerate().position(|(i, (_, w))| !claimed[i] && same_app(&app, w)) {
            Some(index) => {
                claimed[index] = true;
                plan.order.push(windows[index].0);
            }
            None => plan.launch.push((role, app)),
        }
    }
    plan.order.extend(windows.iter().enumerate().filter(|(i, _)| !claimed[*i]).map(|(_, (w, _))| *w));
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE_EXE: &str = r"C:\Users\me\AppData\Local\Programs\Microsoft VS Code\Code.exe";
    const FIREFOX: &str = r"C:\Program Files\Mozilla Firefox\firefox.exe";
    const CLAUDE: &str = "Claude_pzs8sxrjxfjjc!Claude";

    fn apps() -> Vec<(Role, Option<String>)> {
        vec![
            (Role::Editor, Some(CODE_EXE.into())),
            (Role::Browser, Some(FIREFOX.into())),
            (Role::Ai, Some(CLAUDE.into())),
        ]
    }

    #[test]
    fn open_windows_are_put_in_role_order() {
        let windows = [(10, CLAUDE.into()), (11, "notepad.exe".into()), (12, FIREFOX.into()), (13, CODE_EXE.into())];
        let plan = plan(&CODE, &apps(), &windows);
        assert_eq!(plan.order, vec![13, 12, 10, 11]);
        assert!(plan.launch.is_empty() && plan.missing.is_empty());
    }

    #[test]
    fn roles_without_a_window_are_launched() {
        let plan = plan(&CODE, &apps(), &[(5, FIREFOX.into())]);
        assert_eq!(plan.order, vec![5]);
        assert_eq!(plan.launch, vec![(Role::Editor, CODE_EXE.into()), (Role::Ai, CLAUDE.into())]);
    }

    #[test]
    fn an_unchosen_role_is_reported_not_guessed() {
        let mut chosen = apps();
        chosen[2].1 = None;
        let plan = plan(&CODE, &chosen, &[]);
        assert_eq!(plan.missing, vec![Role::Ai]);
        assert_eq!(plan.launch.len(), 2);
    }

    #[test]
    fn one_app_in_two_roles_never_gives_one_window_two_tiles() {
        let chosen = vec![
            (Role::Editor, Some(CODE_EXE.into())),
            (Role::Browser, Some(FIREFOX.into())),
            (Role::Ai, Some(FIREFOX.into())),
        ];
        let plan = plan(&CODE, &chosen, &[(1, CODE_EXE.into()), (2, FIREFOX.into())]);
        assert_eq!(plan.order, vec![1, 2]);
        assert_eq!(plan.launch, vec![(Role::Ai, FIREFOX.into())], "the second role waits for a window of its own");
        let plan = plan_with(&chosen, &[(1, CODE_EXE.into()), (2, FIREFOX.into()), (3, FIREFOX.into())]);
        assert_eq!(plan.order, vec![1, 2, 3]);
        assert!(plan.launch.is_empty());
    }

    fn plan_with(apps: &[(Role, Option<String>)], windows: &[(WindowId, String)]) -> Plan {
        plan(&CODE, apps, windows)
    }

    #[test]
    fn an_updated_app_in_a_new_folder_is_the_same_app() {
        assert!(same_app(r"C:\Apps\Zed\0.150\zed.exe", r"c:/apps/zed/0.151/ZED.EXE"));
        assert!(!same_app(CLAUDE, "Other_pzs8sxrjxfjjc!Claude"));
        assert!(!same_app("", FIREFOX));
    }
}
