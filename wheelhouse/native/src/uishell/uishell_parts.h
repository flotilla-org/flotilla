// The parts a page a person reads or fills in is built from, and the one
// set of measurements and colours they share (docs/design/page-parts.md).

#ifndef UISHELL_PARTS_H
#define UISHELL_PARTS_H

typedef struct UIShell_Look UIShell_Look;
struct UIShell_Look
{
  FNT_Tag font;
  // Heavier, for what a person picked; the same where the font has none.
  FNT_Tag font_strong;
  F32 size;
  // The text's em as drawn, in pixels: every length below is a share of it.
  F32 px;
  // A line of text in a text box or a menu.
  F32 line;
  F32 space_xs;
  F32 space_s;
  F32 space_m;
  F32 space_l;
  F32 radius_small;
  F32 radius_card;
  // Past half a box's height: a pill.
  F32 radius_pill;
  // The corners of a panel beside others.
  F32 radius_panel;
  // Between an icon and the icon or words after it.
  F32 icon_gap;
  // After a paragraph, a code block and a list, before what follows in its
  // text; and between the items of a list written close.
  F32 paragraph_gap;
  F32 item_gap;
  // Between two neighbours in a conversation: of one speaker's run, and
  // where the speaker changes, as well as above the first and below the last.
  F32 run_gap;
  F32 speaker_gap;
  // What the window's look adds around a page and a group of rows.
  F32 section_pad;
  F32 control_h;
  F32 row_h;
  // What panels lie on, and whether the window shows it: else it is the
  // background's colour.
  B32 on_ground;
  Vec4F32 ground;
  Vec4F32 background;
  Vec4F32 text;
  // Text that steps back, the one secondary colour: a tile's second line,
  // a note, a placeholder, a menu row's detail and aside, a dimmed row.
  Vec4F32 muted;
  // A value that may be about to change, until the answer is here.
  Vec4F32 waiting;
  Vec4F32 surface;
  Vec4F32 surface_faint;
  // A card's and an unselected tile's.
  Vec4F32 edge;
  // Above the page and a card: a menu.
  Vec4F32 raised;
  Vec4F32 raised_rule;
  Vec4F32 hover;
  Vec4F32 selection;
  Vec4F32 rule;
  // A selected tile's ring.
  Vec4F32 accent;
  // The primary button's fill, and the text and icon on it.
  Vec4F32 primary;
  Vec4F32 on_primary;
  // Text that says why something can't be done.
  Vec4F32 refusal;
  // The theme's red as it is, for marks and edges.
  Vec4F32 bad;
  // The ring of the box Tab and the arrow keys have reached.
  Vec4F32 focus;
};

// A centred reading column with margin on every side, and the area docked
// at its foot.
typedef struct UIShell_Page UIShell_Page;
struct UIShell_Page
{
  Rng2F32 column;
  Rng2F32 dock;
};

// A page's keyboard focus, which it keeps from frame to frame.
typedef struct UIShell_PageFocus UIShell_PageFocus;
struct UIShell_PageFocus
{
  UI_Key hot;
  // The box to give the keys, once it is built.
  UI_Key next;
  // A text box Tab left, and which way.
  UI_Key left;
  S32 step;
};

// A chip that shows a value, and an arrow that says it opens a menu.
typedef struct UIShell_Chip UIShell_Chip;
struct UIShell_Chip
{
  String8 label;
  // The person's own: heavier, in the text's colour.
  B32 picked;
  B32 waiting;
  B32 open;
};

typedef struct UIShell_TextBox UIShell_TextBox;
struct UIShell_TextBox
{
  U8 text[4096];
  U64 size;
  TxtPt cursor;
  TxtPt mark;
  // Lets go of the keys on the next build.
  B32 blur;
  // The first line it shows, past its most; and the column Up and Down
  // keep to, or -1.
  U64 first_line;
  F32 goal_x;
  // When the cursor last moved: it stays lit a moment, then blinks.
  U64 moved_us;
};

typedef struct UIShell_TextLines UIShell_TextLines;
struct UIShell_TextLines
{
  Rng1U64 *v;
  U64 count;
};

// A key the page takes before the text box: returns whether it took it,
// and with `edited` whether it changed the text.
typedef B32 UIShell_TextBoxKeyHook(void *user, UIShell_TextBox *t, UI_Event *evt, B32 *edited);
// After each edit, before the next key.
typedef void UIShell_TextBoxEditHook(void *user, UIShell_TextBox *t);

typedef struct UIShell_TextBoxParams UIShell_TextBoxParams;
struct UIShell_TextBoxParams
{
  // Names its boxes: `###<id>_text` is the field.
  String8 id;
  // The box that holds its focus (a card's, uishell_card_key).
  UI_Key focus;
  F32 width;
  // It grows to this many lines, then scrolls.
  U64 max_lines;
  String8 placeholder;
  // Another of the page's fields has the keys.
  B32 inactive;
  // Esc reports `escape` and keeps the keys.
  B32 escape_keeps;
  // What Up in an empty box brings back.
  String8 recall;
  // A ghosted hint after byte `hint_at`, until the user types.
  B32 has_hint;
  U64 hint_at;
  String8 hint;
  UIShell_TextBoxKeyHook *take_key;
  UIShell_TextBoxEditHook *edited;
  void *user;
  // On a page built with uishell_page_begin: Tab goes on to its next box, and
  // the placeholder stays until there is text, as such a box may open with
  // the keys.
  UIShell_PageFocus *page;
};

// The keys taken, and the height the text box wants: place it, then build
// it with uishell_text_box_build.
typedef struct UIShell_TextBoxFrame UIShell_TextBoxFrame;
struct UIShell_TextBoxFrame
{
  UIShell_TextBoxParams p;
  UI_Key key;
  UIShell_TextLines lines;
  U64 shown;
  F32 height;
  B32 active;
  B32 enter;
  // Enter with Alt (Option).
  B32 alt;
  B32 escape;
  // A press in it, this build.
  B32 pressed;
};

// The text box to come (uishell_text_field.c): the core's text field, which the
// system's text input writes in where the window manager has one. It looks as
// UIShell_TextBox does, which goes once the boxes left on it have moved. Zero
// is an empty one; uishell_text_field_release frees it.
#define UISHELL_TEXT_FIELD_LIMIT KB(256)

typedef struct UIShell_TextField UIShell_TextField;
struct UIShell_TextField
{
  WhTextField *field;
  // The last insertion would have passed the limit, and none of it went in.
  B32 refused;
  // The first line it shows, past its most.
  U64 first_line;
  // When the text or the caret last changed: it stays lit a moment, then blinks.
  U64 moved_us;
  U64 revision;
  U64 caret;
  // Where it was built, for the system's questions between frames.
  UI_State *ui;
  UI_Key key;
  F32 line;
  // A right click opens its menu here once it has the keys.
  B32 menu_wanted;
  Vec2F32 menu_at;
};

typedef struct UIShell_TextFieldParams UIShell_TextFieldParams;
struct UIShell_TextFieldParams
{
  // As in UIShell_TextBoxParams.
  String8 id;
  UI_Key focus;
  F32 width;
  U64 max_lines;
  String8 placeholder;
  UIShell_PageFocus *page;
};

// As UIShell_TextBoxFrame.
typedef struct UIShell_TextFieldFrame UIShell_TextFieldFrame;
struct UIShell_TextFieldFrame
{
  UIShell_TextFieldParams p;
  WhTextFieldFrame text;
  U64 shown;
  F32 height;
  B32 active;
  B32 enter;
};

// A value a person can change: what it is, what it is now and where that
// comes from.
typedef struct UIShell_Setting UIShell_Setting;
struct UIShell_Setting
{
  String8 label;
  String8 value;
  String8 source;
  // The person chose it: it stands out from the values they didn't, and has
  // an Undo.
  B32 own;
  B32 waiting;
};

// What was done to a setting this build.
typedef struct UIShell_SettingSignal UIShell_SettingSignal;
struct UIShell_SettingSignal
{
  // Opens or closes its menu, with uishell_menu_from(control, at).
  B32 clicked;
  B32 undone;
  UI_Key control;
  UI_Key at;
};

// Which box a menu is open from, which its page keeps from frame to frame.
typedef struct UIShell_MenuFrom UIShell_MenuFrom;
struct UIShell_MenuFrom
{
  // What opens and closes it, and what in that it lies under or over.
  UI_Key control;
  UI_Key at;
  // The keyboard opened it: it goes into the menu.
  B32 enter;
  // The text box that had the keys, which gets them back.
  UI_Key typing;
};

// One of the values a menu offers.
typedef struct UIShell_Choice UIShell_Choice;
struct UIShell_Choice
{
  String8 label;
  String8 note;
  B32 selected;
  // Muted, and still chosen by a click unless `refused`.
  B32 dimmed;
  B32 refused;
};

typedef struct UIShell_MenuRow UIShell_MenuRow;
struct UIShell_MenuRow
{
  String8 label;
  // Muted, after the label.
  String8 detail;
  // Muted, at the row's end.
  String8 aside;
  // An RD_IconKind, or 0 for none.
  U32 icon;
  B32 selected;
  // Muted, and still chosen by a click.
  B32 dimmed;
};

// Something to tell the person: what it says, under it where it is from and
// when, and then what they can do about it.
typedef struct UIShell_NoticeRow UIShell_NoticeRow;
struct UIShell_NoticeRow
{
  String8 text;
  String8 from;
  String8 links[4];
  U64 link_count;
};

// What was clicked in what uishell_failure says.
typedef enum UIShell_FailureClick
{
  UIShell_FailureClick_None,
  UIShell_FailureClick_Act,
  UIShell_FailureClick_More,
}
UIShell_FailureClick;

// What a list row's value is changed with.
typedef enum UIShell_ListControl
{
  UIShell_ListControl_None,
  UIShell_ListControl_Text,
  UIShell_ListControl_Switch,
  UIShell_ListControl_Slider,
  UIShell_ListControl_Action,
}
UIShell_ListControl;

// The text typed in a list row, where the row is being edited.
typedef struct UIShell_ListField UIShell_ListField;
struct UIShell_ListField
{
  U8 *buffer;
  U64 capacity;
  U64 *size;
  TxtPt *cursor;
  TxtPt *mark;
};

// A row of a list a person searches: what it is, and for a setting its value
// and what changes it.
// What a setting's row offers: a value of its own on this device, or the same
// as everywhere again.
typedef enum UIShell_ListHere
{
  UIShell_ListHere_Nothing,
  UIShell_ListHere_CanDiffer,
  UIShell_ListHere_Differs,
}
UIShell_ListHere;

typedef struct UIShell_ListRow UIShell_ListRow;
struct UIShell_ListRow
{
  // An RD_IconKind, or 0 for none.
  U32 icon;
  String8 label;
  // Muted and smaller, after the label.
  String8 detail;
  // Under the label, where the row is tall enough.
  String8 about;
  String8 value;
  // The value reads as code.
  B32 code;
  // Its words are marked where the row has them.
  String8 query;
  U32 depth;
  // It has rows under it, and whether they show.
  B32 opens;
  B32 open;
  // The command whose key bindings it shows, or empty.
  String8 bindings;
  UIShell_ListControl control;
  // A slider's place, from 0 to 1; a switch's 1 when it is on.
  F32 along;
  // An action's button, and that it can't be used now.
  String8 action;
  B32 refused;
  // Where its value comes from, such as "This device".
  String8 from;
  UIShell_ListHere here;
  // It says something is wrong.
  B32 bad;
  B32 reverts;
  B32 writes_code_default;
  // It can open in a workspace of its own.
  B32 opens_apart;
  // Every other row.
  B32 shaded;
  B32 last;
  B32 selected;
  // Set while its value is typed.
  UIShell_ListField field;
};

// What was done to a list row this build.
typedef struct UIShell_ListRowSignal UIShell_ListRowSignal;
struct UIShell_ListRowSignal
{
  UI_Signal row;
  // The box its value is typed in.
  UI_Key field;
  B32 opens;
  B32 edits;
  B32 runs;
  B32 reverts;
  // What `here` offers was taken.
  B32 here;
  B32 writes_code_default;
  B32 opens_apart;
  // Its switch or slider was moved, to `along`.
  B32 moves;
  F32 along;
};

#endif // UISHELL_PARTS_H
