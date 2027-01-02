//! Every setting there is, by what keeps it, in the order lists and pages show
//! them. docs/design/settings.md, "The table".
use super::Page::{Keys, Overview, Privacy, Project, Sidebar, Terminal, Text, Theme, Window};
use super::{amount, code, color, colors, commands, count, from_host, host_action, path, runs, source, switch, text, Scope};

/// What was a setting of the user's or the project's. One in someone's file
/// stays there, and is not read.
pub static REMOVED: &[&str] = &[
    "cursor_scope_lines",
    "cursor_scope_end_annotations",
    "transient_tabs",
    "tab_width",
    "scrolling_animations",
    "tooltip_animations",
    "menu_animations",
    "workspace_animations",
    "animation_speed",
    "smooth_ui_text",
    "hint_ui_text",
    "smooth_code_text",
    "hint_code_text",
    "cursor_trail",
    "show_project_selector",
    "popup_tooltips",
    "popup_cards",
    "overview_readable_tile_width",
    "tool_strip_subject_size",
    "tool_strip_layouts_size",
    "tool_strip_views_size",
    "tool_strip_related_size",
    "compact_menu_bar",
];

pub static SCOPES: &[Scope] = &[
Scope { name: "user", inherits: None, settings: &[
    text("theme", Some("Default (Dark)")).on(Theme, "Themes").label("Theme").about("The colors used throughout Wheelhouse, and the shape of the window where you haven't set it."),
    text("background", Some("")).on(Theme, "Background").label("Background").about("Behind the window, where the theme lets it show, and behind empty panels.")
        .choices(&[("", "As the theme says"), ("off", "Off"), ("garden", "Garden"), ("eddy", "Eddy"), ("spool", "Spool"), ("vesper", "Vesper"), ("copper", "Copper")]),
    switch("background_moves", true).on(Theme, "Background").label("Moving").about("Off, a moving background holds still. It does on battery too, and where the system reduces motion."),
    switch("see_through", true).on(Theme, "Background").label("See-through").about("The sidebar and panels let the background through as far as their text stays readable. Off, they are solid."),
    colors("theme_colors").on(Theme, "Colors").label("Colors"),
    amount("panel_gap", 0.0, 0.0, 1.0).on(Theme, "Shape").label("Space between panels").about("In ems. 0 joins them with one line."),
    amount("panel_border_px", 1.0, 0.0, 4.0).on(Theme, "Shape").label("Panel border").about("In whole pixels. 0 draws none."),
    amount("panel_corner_radius", 0.0, 0.0, 2.0).on(Theme, "Shape").label("Panel corners").about("How far they are rounded, in ems."),
    amount("rounded_corner_amount", 1.0, 0.0, 1.0).on(Theme, "Shape").label("Rounded corners").about("How round buttons, menus and other small things are."),
    switch("panel_ground", false).on(Theme, "Shape").label("Panels on a ground").about("Draws the window behind the panels, the sidebar and the title bar in the theme's ground color, with no line between them."),
    text("tab_style", Some("body")).on(Theme, "Shape").label("Tabs").about("How the selected tab is drawn.")
        .choices(&[("body", "Opens into the panel"), ("line", "Underlined"), ("segmented", "Raised"), ("pill", "Soft fill")]),
    amount("row_padding", 0.0, 0.0, 1.0).on(Theme, "Shape").label("Row spacing").about("Extra height for the sidebar's and menus' rows, in ems. Terminals, tables and code keep their own."),
    amount("section_padding", 0.0, 0.0, 2.0).on(Theme, "Shape").label("Section spacing").about("Extra space around a page and the sidebar's groups, in ems."),
    text("glass", Some("")).on(Theme, "Shape").label("Glass").about("How menus, hover cards and a View's bars are drawn. A software renderer, reduce transparency and increase contrast each allow less.")
        .choices(&[("", "As the theme says"), ("off", "Off"), ("tint", "See-through"), ("blur", "Blurred"), ("liquid", "Liquid")]),
    switch("drop_shadows", true).on(Theme, "Shape").label("Shadows").about("Under menus and other things that float."),

    count("font_size", Some(11), 6, 72).on(Text, "Size").label("Text size").about("In every window that has none of its own."),
    amount("row_height", 3.0, 1.75, 5.0).on(Text, "Size").label("Row height").about("In multiples of the text size, in every window that has none of its own."),
    text("main_font", Some("")).on(Text, "Fonts").on_device().label("Interface font").about("The path of a font file. Empty uses the one that comes with Wheelhouse."),
    text("code_font", Some("")).on(Text, "Fonts").on_device().label("Code font").about("The path of a font file for code and terminals. Empty uses the one that comes with Wheelhouse."),

    switch("animations", true).on(Window, "Window").label("Animations").about("Off, everything moves at once. The system's reduce motion stops the flights between workspaces too."),
    switch("mac_window_decorations", true).on(Window, "Window").on_device().label("Mac window buttons").about("Shows the Mac's own close, minimize and zoom buttons in the title bar."),
    switch("mac_native_menu_bar", true).on(Window, "Window").on_device().label("Mac menu bar").about("Has the menus in the Mac's own menu bar. Off, a button in the title bar opens them."),
    switch("popup_windows", true).on(Window, "Window").label("Menus past the window's edge").about("Shows menus, tooltips and cards in windows of their own, where the system can."),
    switch("overlay_scrollbars", true).on(Window, "Window").label("Thin scroll bars").about("They float over what they scroll and fade when idle."),
    switch("use_native_file_system_dialog", false).on(Window, "Window").label("The system's file dialog").about("Opens and saves files with it, instead of Wheelhouse's own."),
    amount("inactive_panel_dim", 0.3, 0.0, 0.8).on(Window, "Panels").label("Fade other panels").about("How far those without the keyboard fade toward their background."),
    text("panel_actions", Some("auto")).on(Window, "Panels").label("Panel menu").about("When the ⋯ at the end of a panel's tabs shows.")
        .choices(&[("auto", "In use or pointed at"), ("always", "Always")]),

    commands(super::footer::SETTING, super::footer::DEFAULT).on(Sidebar, "Sidebar").label("Footer shortcuts").about("The buttons at the sidebar's foot. Add, move and remove them there, while arranging.")
        .choices(super::footer::COMMANDS),
    amount("small_controls", 0.5, 0.0, 1.0).on(Sidebar, "Sidebar").label("Small buttons").about("How strongly + and ⋯ show until you point at them."),
    switch("hover_cards_outside_sidebar", false).on(Sidebar, "Sidebar").label("Hover cards beside the sidebar").about("Off, they open over it."),
    text("sidebar_tab_style", Some("line")).on(Sidebar, "Sidebar").label("Section tabs").about("How a sidebar section draws its tabs.")
        .choices(&[("body", "Opens into the section"), ("line", "Underlined"), ("segmented", "Raised")]),
    amount("tab_gap", 0.4, 0.0, 1.0).on(Sidebar, "Tabs").label("Space between tabs").about("In ems. 0 joins them."),
    amount("tab_height", 3.0, 1.75, 5.0).on(Sidebar, "Tabs").label("Tab height").about("In multiples of the text size, in every window that has none of its own."),
    switch("tabs_in_title_bar", false).on(Sidebar, "Tabs").label("Tabs in the title bar").about("The top row of panels."),
    switch("show_tool_strip", true).on(Sidebar, "Tool strip").label("Tool strip").about("At the workspace's left edge, when it holds something besides the View on screen."),
    text("view_dock_style", Some("sectioned")).on(Sidebar, "Tool strip").label("Its sections").about("How a View Dock draws them.")
        .choices(&[("sectioned", "One shape, with rules"), ("pills", "A shape each"), ("tabs", "Tab strips")]),
    switch("tool_strip_wide", false).on(Sidebar, "Tool strip").on_device().label("Names beside its icons").about("And what each is doing. Dragging the strip's edge changes it too."),
    amount("tool_strip_width", 19.0, 9.0, 40.0).on(Sidebar, "Tool strip").on_device().label("Its width with names").about("In multiples of the text size."),

    text("terminal_fallback_fonts", Some("")).on(Terminal, "Terminals").on_device().label("Fallback fonts").about("Paths of font files for what the code font lacks, with a comma between them."),
    switch("direct_cleat_attach", true).on(Terminal, "Terminals").on_device().label("Attach straight to Cleat").about("Off, a vessel's terminal opens through its attach command when there is one. Changing it reopens open terminals."),
    text("agent_opens_as", Some("automatic")).on(Terminal, "Agents").label("Agent opens as").about("What opening an agent shows. Changing it reopens open agents.")
        .choices(&[("automatic", "Its conversation, else its terminal"), ("conversation", "Its conversation"), ("terminal", "Its terminal")]),

    runs("keyboard_shortcuts", "open_palette", "Open commands").on(Keys, "Shortcuts").label("Keyboard shortcuts").about("Each command is listed with its keys, which are changed there."),
    runs("default_shortcuts", "reset_to_default_bindings", "Put back").on(Keys, "Shortcuts").label("Default shortcuts").about("Takes back every shortcut you changed, added or removed."),
    switch("focus_menu_bar_with_alt", true).on(Keys, "Menus").label("Alt goes to the menus").about("Pressing and releasing Alt moves the keyboard to their button, and Alt with a menu's letter opens it."),

    text("overview_view_mode", Some("rows")).on(Overview, "Layout").label("Overview layout").about("How it lays out the workspaces of a group.")
        .choices(&[("rows", "A row that slides"), ("grid", "A block of tiles")]),
    text("overview_grid_packing", Some("shelves")).on(Overview, "Layout").label("Blocks of tiles").about("How the grid fits its groups together.")
        .choices(&[("shelves", "Tiles of one size"), ("treemap", "By how many workspaces")]),

    text(crate::card::SETTING, Some("")).label("Cards").about("The Profile of each kind of thing's cards where it isn't Standard, as convoy=Compact, cr=Detailed."),

    text("automation", Some("full")).on(Privacy, "Other programs").on_device().label("Automation").about("What programs on this device may do with Wheelhouse. Terminals are told of a change at the next launch.")
        .choices(&[("off", "Nothing"), ("observe", "Look"), ("full", "Look and act")]),
    text("automation_terminal_text", Some("off")).on(Privacy, "Other programs").on_device().label("Terminals' text").about("Whether those programs may read what a terminal shows. Never what has scrolled away.")
        .choices(&[("off", "No"), ("screen", "What is on screen")]),
    text("accessibility", Some("on")).on(Privacy, "Other programs").on_device().label("Accessibility").about("Whether screen readers and other assistive tools may read and use the windows. Automation doesn't limit it.")
        .choices(&[("on", "On"), ("off", "Off")]),
    switch("deny_application_clipboard_writes", false).on(Privacy, "Clipboard").on_device().label("Keep terminal programs off the clipboard").about("Stops them writing or clearing it. Your own Copy still works."),
] },
Scope { name: "project", inherits: None, settings: &[
    text("name", None).on(Project, "").label("Name").about("What Wheelhouse calls it."),
    text("theme", Some("None")).on(Project, "").label("Theme").about("Used instead of yours in windows that use their project's."),
    colors("theme_colors").label("Project Theme").about("The project's theme colors, which can override the user's theme."),
] },
Scope { name: "theme_color", inherits: None, settings: &[
    text("tags", None).label("Tags"),
    color("value").label("Value"),
] },
Scope { name: "window", inherits: None, settings: &[
    text("label", None).label("Workspace Name").about("Name of the window-backed workspace."),
    count("font_size", Some(11), 6, 72).inherited().label("Window Font Size").about("Controls the window's default font size."),
    amount("row_height", 3.0, 1.75, 5.0).inherited().label("Window Row Height").about("Controls the window's default row height, in multiples of the font size."),
    amount("tab_height", 3.0, 1.75, 5.0).inherited().label("Tab Height").about("Controls the height of tabs, in multiples of the font size."),
    switch("use_project_theme", true).label("Use Project Theme").about("Prefer using the project theme for this window, if any."),
] },
Scope { name: "workspace", inherits: None, settings: &[
    text("label", None).label("Workspace Name"),
    text("theme", None).label("Workspace Theme").about("The theme this workspace is drawn in. Empty is the window's."),
] },
Scope { name: "tab", inherits: None, settings: &[
    count("font_size", None, 6, 72).label("Tab Font Size").about("Controls the tab's font size.").inherited(),
] },
Scope { name: "recent_project", inherits: None, settings: &[
    path("path").label("Path"),
    text("name", None).label("Name"),
] },
Scope { name: "text", inherits: Some("tab"), settings: &[
    source("expression").label("Expression").about("An expression to describe data which should be viewed as text or code."),
    code("lang").label("Language").about("The language that the text should be interpreted as being within."),
    text("text", None).label("Text").about("Text shown by value, without an expression: a code Block opened in a new View."),
    switch("show_line_numbers", true).label("Show Line Numbers").about("Controls whether or not line numbers are shown."),
    switch("line_wrapping", true).label("Line Wrapping").about("Splits textual lines into multiple visual lines."),
    switch("scroll_to_bottom_on_change", false).label("Scroll To Bottom On Change").about("Scrolls to the bottom if the text is changed."),
    switch("auto", false).label("Transient").about("Controls whether or not this tab will be automatically replaced.").no_revert(),
] },
Scope { name: "binary", inherits: Some("tab"), settings: &[
    source("expression").label("Expression").about("An expression to describe data which should be viewed as binary."),
    count("num_columns", Some(16), 1, 64).label("Number of Columns").about("The number of byte columns to build before building a new row.").shown_unless("auto_columns"),
    switch("auto_columns", false).label("Automatically Size Columns").about("Determines the number of byte columns based on the available space."),
] },
Scope { name: "terminal", inherits: Some("tab"), settings: &[
    from_host("hosting", "terminal_hosting").label("Hosting"),
    host_action("hosting_action", "terminal_hosting").label("Hosting Action").about("Hand to daemon or Adopt the current terminal."),
    switch("show_hosting_overlay", false).label("Show Hosting Overlay").about("Show terminal hosting metadata and its action on the canvas."),
    text("command", None).label("Command").about("The command to run when a provider is attached."),
    path("cwd").label("Working Directory").about("The working directory to use when a provider is attached."),
    text("cleat_transport", None).label("Cleat Transport").about("How a Cleat endpoint saved before Tender publications is reached: local, or ssh to Cleat Host."),
    text("cleat_host", None).label("Cleat Host").about("The ssh destination of a remote Cleat endpoint."),
    text("cleat_runtime_root", None).label("Cleat Runtime Root").about("The endpoint daemon's runtime root; empty for the one Cleat discovers."),
    text("cleat_daemon", None).label("Cleat Daemon").about("The endpoint's daemon; empty for the default daemon."),
    text("cleat_scope", None).label("Cleat Scope").about("The scope of the Tender publication of a Cleat endpoint's daemon."),
    text("cleat_name", None).label("Cleat Name").about("The name of the Tender publication of a Cleat endpoint's daemon."),
    text("cleat_socket", None).label("Cleat Socket").about("The Binding's socket on this machine, which a Cleat endpoint is reached through."),
    text("cleat_session", None).label("Cleat Session").about("The endpoint session this terminal attaches to; it is never created here."),
    text("cleat_command", None).label("Remote Cleat Command").about("The Cleat the remote host runs for ssh endpoints; default cleat."),
] },
Scope { name: "terminal_fixture", inherits: Some("terminal"), settings: &[
] },
Scope { name: "scroll_region_fixture", inherits: Some("tab"), settings: &[
] },
Scope { name: "table", inherits: Some("tab"), settings: &[
] },
Scope { name: "rich_text", inherits: Some("tab"), settings: &[
    source("expression").label("Expression").about("The markdown file, or conversation, shown as Rich Text."),
    text("markdown", None).label("Markdown").about("Markdown shown by value, without a file."),
    text("thread", None).label("Thread").about("A conversation's subagent thread to show alone."),
    text("agent_endpoint", None).label("Agent Endpoint").about("The producer whose thread this watches: its socket, or over tender what it is published as."),
    text("agent_thread", None).label("Agent Thread").about("The thread watched at the agent endpoint."),
    text("agent_transport", None).label("Agent Transport").about("How the agent endpoint is reached: local, tender for a Tender publication, or flotillad for a finished crew's saved conversation."),
    text("agent_host", None).label("Agent Host").about("The host of an agent endpoint saved over ssh, which is not read any more."),
    text("container_styles", None).label("Container Styles").about("How Containers present: document or chat; by default chat for a conversation."),
    switch("auto", false).label("Transient").about("Controls whether or not this tab will be automatically replaced.").no_revert(),
] },
Scope { name: "checklist", inherits: Some("tab"), settings: &[
    source("expression").label("Expression").about("A conversation file whose thread's state document this shows, instead of a watched agent thread."),
    text("document", None).label("Document").about("The state document's key, such as checklist."),
    text("agent_endpoint", None).label("Agent Endpoint").about("The producer whose thread this watches: its socket, or over tender what it is published as."),
    text("agent_thread", None).label("Agent Thread").about("The thread watched at the agent endpoint."),
    text("agent_transport", None).label("Agent Transport").about("How the agent endpoint is reached: local, tender for a Tender publication, or flotillad for a finished crew's saved conversation."),
    text("agent_host", None).label("Agent Host").about("The host of an agent endpoint saved over ssh, which is not read any more."),
] },
Scope { name: "agent_tasks", inherits: Some("tab"), settings: &[
    source("expression").label("Expression").about("A conversation file whose thread's state document this shows, instead of a watched agent thread."),
    text("document", None).label("Document").about("The state document's key, such as checklist."),
    text("agent_endpoint", None).label("Agent Endpoint").about("The producer whose thread this watches: its socket, or over tender what it is published as."),
    text("agent_thread", None).label("Agent Thread").about("The thread watched at the agent endpoint."),
    text("agent_transport", None).label("Agent Transport").about("How the agent endpoint is reached: local, tender for a Tender publication, or flotillad for a finished crew's saved conversation."),
    text("agent_host", None).label("Agent Host").about("The host of an agent endpoint saved over ssh, which is not read any more."),
] },
Scope { name: "agent_output", inherits: Some("tab"), settings: &[
    source("expression").label("Expression").about("A conversation file whose thread's task this shows the output of, instead of a watched agent thread."),
    text("task", None).label("Task").about("The id of the task whose output this shows."),
    text("agent_endpoint", None).label("Agent Endpoint").about("The producer whose thread this watches: its socket, or over tender what it is published as."),
    text("agent_thread", None).label("Agent Thread").about("The thread watched at the agent endpoint."),
    text("agent_transport", None).label("Agent Transport").about("How the agent endpoint is reached: local, tender for a Tender publication, or flotillad for a finished crew's saved conversation."),
    text("agent_host", None).label("Agent Host").about("The host of an agent endpoint saved over ssh, which is not read any more."),
] },
];
