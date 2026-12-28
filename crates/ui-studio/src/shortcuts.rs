//! Every keyboard shortcut of the studio UI, in one table (plan 06 slice 5). The handlers in
//! `menus`, `groups`, `browser`, `keys` and `mixer` ask this table ([`pressed`], [`hit`]) and the
//! menus show its text ([`label`]); Help > Keyboard Shortcuts renders it.
//!
//! The map is our own, not the engine's Pro Tools strings. Where Ableton and Cubase disagree,
//! the Ableton binding wins; each such choice is noted on its row. Logic keys stay
//! where neither Ableton nor Cubase has one for the action.
//!
//! Matching is exact: a row fires only when the held modifiers are the row's, no more (egui's own
//! `consume_key` ignores extra Shift and Alt, which let the piano roll's plain arrows swallow
//! Alt+Up and Ctrl+Alt+C act as Copy). Same key in two scopes is fine: the narrower handler runs
//! first while its pane has the keyboard (piano roll, browser drag, dialogs).

use egui::{Key, Modifiers};

/// Where a shortcut applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub enum Scope {
    /// Anywhere, unless a text field or dialog has the keyboard.
    Global,
    /// The arrangement and track list (also the selection the mixer shares).
    Arrangement,
    /// The piano roll, while it is open and active.
    PianoRoll,
    /// The piano roll while Step entry is on (its keys shadow the notes' Delete and the digits).
    Step,
    /// The browser (its drag, its Add Folder field).
    Browser,
    /// Mixer strips and the device chain (the control under the pointer, a readout being typed).
    Mixer,
    /// Modal questions (save changes, delete tracks).
    Dialog,
    /// A track or clip name being typed in place (slice 6).
    Rename,
    /// Automation lanes with points selected (slice 7).
    Automation,
    /// A device editor window: the one last clicked or opened (326-M).
    Editor,
    /// The focused Sampler: its Pads view (Clear pad), its Slices view (Audition slice) and its
    /// Instrument view (Cancel zone drag).
    Sampler,
    /// The focused Sampler's Slices view, the bench: the slice selection, the marker nudges and
    /// Delete (its own scope: Delete clears a pad on the Pads view).
    SamplerSlices,
    /// The focused Sampler's Instrument view, the key map: the zone selection, the waveform
    /// handles' nudges and Delete (its own scope, as the Slices view's).
    SamplerInstrument,
    /// Window > MIDI Mappings while a mapping is being added or edited: the target search, a
    /// typed source.
    MidiMappings,
    /// The audio clip editor (the Editor tab's audio half), while it has the keyboard (ADR 0067).
    ClipEditor,
    /// The search box in the transport bar, while it has the keyboard (#972).
    Search,
}

impl Scope {
    pub const ALL: [Scope; 16] = [
        Scope::Global,
        Scope::Arrangement,
        Scope::PianoRoll,
        Scope::Step,
        Scope::ClipEditor,
        Scope::Automation,
        Scope::Browser,
        Scope::Mixer,
        Scope::Dialog,
        Scope::Rename,
        Scope::Editor,
        Scope::Sampler,
        Scope::SamplerSlices,
        Scope::SamplerInstrument,
        Scope::MidiMappings,
        Scope::Search,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Scope::Global => "Global",
            Scope::Arrangement => "Arrangement",
            Scope::PianoRoll => "Piano roll",
            Scope::Step => "Step entry",
            Scope::Browser => "Browser",
            Scope::Mixer => "Mixer",
            Scope::Dialog => "Dialogs",
            Scope::Rename => "Name field",
            Scope::Automation => "Automation",
            Scope::Editor => "Device editor",
            Scope::Sampler => "Sampler",
            Scope::SamplerSlices => "Sampler slices",
            Scope::SamplerInstrument => "Sampler instrument",
            Scope::MidiMappings => "MIDI Mappings",
            Scope::ClipEditor => "Audio editor",
            Scope::Search => "Search",
        }
    }
}

/// What a shortcut does. One action may have several rows (several keys).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    PlayStop,
    Record,
    Rename,
    RenameApply,
    RenameCancel,
    Bounce,
    BounceInPlace,
    UndoHistory,
    NewAudioTrack,
    NewInstrumentTrack,
    ReturnToZero,
    Cycle,
    CycleToSelection,
    New,
    Open,
    OpenRecent,
    Save,
    SaveAs,
    Undo,
    Redo,
    ToggleMixer,
    ToggleDevices,
    FullMixer,
    ToggleBrowser,
    ToggleEditor,
    ClipEditorZoomIn,
    ClipEditorZoomOut,
    ClipEditorZoomToClip,
    ClipEditorZoomBack,
    ClipEditorPageEarlier,
    ClipEditorPageLater,
    ClipEditorTaller,
    ClipEditorShorter,
    ClipEditorLeave,
    ClearClipIndicators,
    Copy,
    Cut,
    Paste,
    Duplicate,
    Split,
    Join,
    Crop,
    TrimStart,
    TrimEnd,
    NudgeEarlier,
    NudgeLater,
    NudgeEarlierFine,
    NudgeLaterFine,
    FadeInToCursor,
    FadeOutFromCursor,
    Delete,
    SelectAll,
    SelectNone,
    ZoomIn,
    ZoomOut,
    TrackHeightIn,
    TrackHeightOut,
    ZoomInterfaceIn,
    ZoomInterfaceOut,
    ResetInterfaceZoom,
    Group,
    Ungroup,
    TrackUp,
    TrackDown,
    ResetControl,
    ReadoutApply,
    ReadoutCancel,
    MappingApply,
    MappingCancel,
    NotesFocus,
    NotesClose,
    NotesSelectAll,
    NotesDuplicate,
    NotesQuantize,
    NotesTransposeUp,
    NotesTransposeDown,
    NotesOctaveUp,
    NotesOctaveDown,
    NotesUp,
    NotesDown,
    NotesEarlier,
    NotesLater,
    NotesDelete,
    NotesGridNarrow,
    NotesGridWiden,
    NotesGridTriplet,
    NotesGridSnap,
    NotesFold,
    StepToggle,
    StepRest,
    StepTieRest,
    StepBack,
    StepCursorLeft,
    StepCursorRight,
    StepHome,
    StepEnd,
    StepWhole,
    StepHalf,
    StepQuarter,
    StepEighth,
    StepSixteenth,
    StepThirtySecond,
    BrowserCancel,
    BrowserAddFolder,
    PickerPickFirst,
    DialogConfirm,
    DialogCancel,
    CloseEditor,
    SamplerClearPad,
    SamplerAuditionSlice,
    SamplerPreviousSlice,
    SamplerNextSlice,
    SamplerNudgeEarlier,
    SamplerNudgeLater,
    SamplerNudgeEarlierTen,
    SamplerNudgeLaterTen,
    SamplerRemoveMarker,
    SamplerCancelDrag,
    SamplerCancelZoneDrag,
    SamplerPreviousZone,
    SamplerNextZone,
    SamplerZoneAbove,
    SamplerZoneBelow,
    SamplerNudgeHandleEarlier,
    SamplerNudgeHandleLater,
    SamplerNudgeHandleEarlierTen,
    SamplerNudgeHandleLaterTen,
    SamplerRemoveZone,
    SamplerMakeGroup,
    SamplerCancelMakeGroup,
    ToggleAutomation,
    GridNarrow,
    GridWiden,
    GridTriplet,
    GridSnap,
    DeletePoints,
    DeselectPoints,
    OpenContextMenu,
    ToggleInfo,
    Search,
    SearchNext,
    SearchPrevious,
    SearchTake,
    SearchClose,
}

/// One row: an action on a key in a scope.
#[derive(Debug, Clone, Copy)]
pub struct Shortcut {
    pub action: Action,
    pub label: &'static str,
    pub mods: Modifiers,
    pub key: Key,
    pub scope: Scope,
    /// Where the key comes from, and the choice made when DAWs disagree.
    pub note: &'static str,
}

const NONE: Modifiers = Modifiers::NONE;
const CMD: Modifiers = Modifiers::COMMAND;
const ALT: Modifiers = Modifiers::ALT;
const SHIFT: Modifiers = Modifiers::SHIFT;
const CMD_SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::COMMAND };
const ALT_SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::ALT };
const CMD_ALT: Modifiers = Modifiers { alt: true, ..Modifiers::COMMAND };

const fn row(action: Action, label: &'static str, mods: Modifiers, key: Key, scope: Scope, note: &'static str) -> Shortcut {
    Shortcut { action, label, mods, key, scope, note }
}

use Action as A;
use Scope as S;

/// The table. The first row of an action is the one its menu shows.
pub const TABLE: &[Shortcut] = &[
    row(A::SamplerClearPad, "Clear pad", NONE, Key::Delete, S::Sampler, "The selected pad; one undo step."),
    row(A::SamplerClearPad, "Clear pad", NONE, Key::Backspace, S::Sampler, "Same as Delete."),
    row(
        A::SamplerAuditionSlice,
        "Audition slice",
        NONE,
        Key::Space,
        S::Sampler,
        "The selected slice while the Slices view has the keyboard, held as long as the key; Space plays the song elsewhere.",
    ),
    row(A::SamplerAuditionSlice, "Audition slice", NONE, Key::Enter, S::Sampler, "Same as Space."),
    row(A::SamplerPreviousSlice, "Previous slice", NONE, Key::ArrowLeft, S::SamplerSlices, "Selects the slice before; the design's round 2."),
    row(A::SamplerNextSlice, "Next slice", NONE, Key::ArrowRight, S::SamplerSlices, "Selects the slice after; the design's round 2."),
    row(
        A::SamplerNudgeEarlier,
        "Nudge marker earlier",
        ALT,
        Key::ArrowLeft,
        S::SamplerSlices,
        "The selected slice's start marker, one frame (Manual); one undo step.",
    ),
    row(
        A::SamplerNudgeLater,
        "Nudge marker later",
        ALT,
        Key::ArrowRight,
        S::SamplerSlices,
        "The selected slice's start marker, one frame (Manual); one undo step.",
    ),
    row(A::SamplerNudgeEarlierTen, "Nudge marker earlier ×10", ALT_SHIFT, Key::ArrowLeft, S::SamplerSlices, "Ten frames (Manual)."),
    row(A::SamplerNudgeLaterTen, "Nudge marker later ×10", ALT_SHIFT, Key::ArrowRight, S::SamplerSlices, "Ten frames (Manual)."),
    row(
        A::SamplerRemoveMarker,
        "Remove slice marker",
        NONE,
        Key::Delete,
        S::SamplerSlices,
        "The selected slice's start marker, never the loop start; one undo step.",
    ),
    row(A::SamplerCancelDrag, "Cancel marker drag", NONE, Key::Escape, S::SamplerSlices, "Sends nothing; the marker stays where it was."),
    row(
        A::SamplerCancelZoneDrag,
        "Cancel pad or zone drag",
        NONE,
        Key::Escape,
        S::Sampler,
        "A pad drag on the Pads view, or a key-map edge, root or waveform handle drag on the Instrument view; sends nothing.",
    ),
    row(A::SamplerPreviousZone, "Previous zone", NONE, Key::ArrowLeft, S::SamplerInstrument, "The zone to the left on the key map."),
    row(A::SamplerNextZone, "Next zone", NONE, Key::ArrowRight, S::SamplerInstrument, "The zone to the right on the key map."),
    row(A::SamplerZoneAbove, "Zone above", NONE, Key::ArrowUp, S::SamplerInstrument, "The next higher velocity layer over the same keys."),
    row(A::SamplerZoneBelow, "Zone below", NONE, Key::ArrowDown, S::SamplerInstrument, "The next lower velocity layer over the same keys."),
    row(
        A::SamplerNudgeHandleEarlier,
        "Nudge handle earlier",
        ALT,
        Key::ArrowLeft,
        S::SamplerInstrument,
        "The zone waveform's last-used handle (S or E), one frame; one undo step; the Slices view's nudge.",
    ),
    row(
        A::SamplerNudgeHandleLater,
        "Nudge handle later",
        ALT,
        Key::ArrowRight,
        S::SamplerInstrument,
        "The zone waveform's last-used handle (S or E), one frame; one undo step; the Slices view's nudge.",
    ),
    row(A::SamplerNudgeHandleEarlierTen, "Nudge handle earlier ×10", ALT_SHIFT, Key::ArrowLeft, S::SamplerInstrument, "Ten frames."),
    row(A::SamplerNudgeHandleLaterTen, "Nudge handle later ×10", ALT_SHIFT, Key::ArrowRight, S::SamplerInstrument, "Ten frames."),
    row(
        A::SamplerRemoveZone,
        "Remove zone",
        NONE,
        Key::Delete,
        S::SamplerInstrument,
        "The selected zone, after a question (the destructive-action pattern); one undo step.",
    ),
    row(
        A::SamplerMakeGroup,
        "Make group",
        NONE,
        Key::Enter,
        S::SamplerInstrument,
        "While the Group panel asks about a pad's zone: the Notice's default answer; one undo step.",
    ),
    row(
        A::SamplerCancelMakeGroup,
        "Cancel make group",
        NONE,
        Key::Escape,
        S::SamplerInstrument,
        "While the Group panel asks about a pad's zone: sends nothing; the window stays.",
    ),
    // Transport.
    row(A::PlayStop, "Play / Stop", NONE, Key::Space, S::Global, "All DAWs."),
    row(
        A::Record,
        "Record",
        NONE,
        Key::R,
        S::Global,
        "Logic. Cubase records on numpad *, which egui does not tell apart from *; Ableton has no bare-key record.",
    ),
    row(A::Record, "Record", NONE, Key::F9, S::Global, "Ableton and Cubase. Ctrl+R is Rename (Ableton) since slice 6; Logic records on it."),
    row(A::NewAudioTrack, "New Audio Track", CMD, Key::T, S::Global, "Ableton (Insert Audio Track)."),
    row(A::NewInstrumentTrack, "New Instrument Track", CMD_SHIFT, Key::T, S::Global, "Ableton (Insert MIDI Track)."),
    row(A::ReturnToZero, "Return to Zero", NONE, Key::Home, S::Global, "Ableton and Cubase."),
    row(
        A::ReturnToZero,
        "Return to Zero",
        NONE,
        Key::Enter,
        S::Global,
        "Logic's Return. Cubase's numpad Enter plays instead; Ableton has none, so Logic's stays.",
    ),
    row(
        A::Cycle,
        "Cycle On / Off",
        NONE,
        Key::C,
        S::Global,
        "Logic. Cubase uses numpad /. Turning Cycle on with clips or a time range selected sets the region to them, even when one exists; with nothing selected it reuses the region, or makes four bars from the playhead's bar.",
    ),
    row(
        A::CycleToSelection,
        "Set Cycle to Selection",
        CMD,
        Key::L,
        S::Global,
        "Ableton's Loop Selection (Logic's Set Locators by Selection is Cmd+U, taken by Quantize in the piano roll). Sets the region from the selected clips or time range without toggling Cycle.",
    ),
    // File.
    row(A::New, "New", CMD, Key::N, S::Global, "All DAWs."),
    row(A::Open, "Open…", CMD, Key::O, S::Global, "All DAWs."),
    row(A::OpenRecent, "Open Most Recent", CMD_SHIFT, Key::O, S::Global, "Ours. Opens the first Open Recent entry."),
    row(A::SaveAs, "Save As…", CMD_SHIFT, Key::S, S::Global, "All DAWs. Checked before Save."),
    row(A::Save, "Save", CMD, Key::S, S::Global, "All DAWs."),
    row(A::BounceInPlace, "Commit… / Bounce in Place", ALT_SHIFT, Key::C, S::Global, "Track Commit opens the Bounce in Place form."),
    row(A::Bounce, "Export Audio…", CMD_SHIFT, Key::R, S::Global, "Ableton (Export Audio/Video). Formerly Bounce…. Checked before Rename."),
    // Undo.
    row(A::Redo, "Redo", CMD_SHIFT, Key::Z, S::Global, "Cubase and Logic. Checked before Undo."),
    row(A::Redo, "Redo", CMD, Key::Y, S::Global, "Ableton on Windows."),
    row(A::Undo, "Undo", CMD, Key::Z, S::Global, "All DAWs."),
    row(A::UndoHistory, "Undo History", ALT, Key::Z, S::Global, "Logic; Ableton and Cubase have no key for it."),
    // Views.
    row(A::ZoomInterfaceIn, "Zoom Interface In", CMD, Key::Equals, S::Global, "Ableton: scale the whole interface."),
    row(A::ZoomInterfaceIn, "Zoom Interface In", CMD, Key::Plus, S::Global, "The + key, including the numeric keypad."),
    row(A::ZoomInterfaceIn, "Zoom Interface In", CMD_SHIFT, Key::Plus, S::Global, "The + key where it takes Shift."),
    row(A::ZoomInterfaceOut, "Zoom Interface Out", CMD, Key::Minus, S::Global, "Ableton: scale the whole interface."),
    row(A::ResetInterfaceZoom, "Reset Interface Zoom", CMD, Key::Num0, S::Global, "Reset the interface to 100%."),
    row(A::ToggleBrowser, "Browser", CMD_ALT, Key::B, S::Global, "Ableton."),
    row(A::ToggleMixer, "Mixer", CMD_ALT, Key::M, S::Global, "Ableton (mixer section). Cubase's F3 opens the full mixer below."),
    row(A::ToggleDevices, "Devices", CMD_ALT, Key::L, S::Global, "Ableton (detail view)."),
    row(A::FullMixer, "Full Mixer Window", NONE, Key::F3, S::Global, "Cubase (MixConsole); Ableton has no key for it."),
    row(A::ToggleEditor, "Editor", CMD_ALT, Key::K, S::Global, "Ours; Ableton toggles its clip view with Shift+Tab, which egui keeps for focus."),
    row(A::ClearClipIndicators, "Clear Clip Indicators", ALT, Key::C, S::Global, "SoundCraft's. Checked before Cycle (C)."),
    // Arrangement editing.
    row(A::Copy, "Copy", CMD, Key::C, S::Arrangement, "All DAWs."),
    row(A::Cut, "Cut", CMD, Key::X, S::Arrangement, "All DAWs."),
    row(A::Paste, "Paste at Cursor", CMD, Key::V, S::Arrangement, "All DAWs; pastes at the edit cursor."),
    row(A::Duplicate, "Duplicate", CMD, Key::D, S::Arrangement, "Ableton and Cubase agree."),
    row(A::Split, "Split at Cursor", CMD, Key::E, S::Arrangement, "Ableton wins over Cubase (Alt+X) and Logic (T)."),
    row(
        A::Join,
        "Join / Consolidate",
        CMD,
        Key::J,
        S::Arrangement,
        "Ableton's Consolidate (Ctrl+J) and Logic's Join (Cmd+J). Joins the span from the first to the last selected clip on a track, as Ableton does.",
    ),
    row(
        A::Crop,
        "Crop to Selection",
        CMD_SHIFT,
        Key::J,
        S::Arrangement,
        "Ableton's Crop Selected Clips (Ctrl+Shift+J). Logic has no default key for its Crop (it works through the marquee), so nothing to defer to.",
    ),
    row(
        A::TrimStart,
        "Trim Start to Cursor",
        NONE,
        Key::OpenBracket,
        S::Arrangement,
        "Ours, Logic-style: Logic's Set Region Start to Playhead Position has no default key; Ableton has no such command.",
    ),
    row(
        A::TrimEnd,
        "Trim End to Cursor",
        NONE,
        Key::CloseBracket,
        S::Arrangement,
        "Ours, Logic-style: Logic's Set Region End to Playhead Position has no default key; Ableton has no such command.",
    ),
    row(
        A::NudgeEarlier,
        "Nudge Clips Earlier by Grid Step (a quarter step with snap off)",
        ALT,
        Key::ArrowLeft,
        S::Arrangement,
        "Ableton nudges selected clips with the arrow keys; Logic has no default. Ours: Alt+arrows, because plain arrows move the cursor here.",
    ),
    row(
        A::NudgeLater,
        "Nudge Clips Later by Grid Step (a quarter step with snap off)",
        ALT,
        Key::ArrowRight,
        S::Arrangement,
        "Ableton nudges selected clips with the arrow keys; Logic has no default. Ours: Alt+arrows, because plain arrows move the cursor here.",
    ),
    row(A::NudgeEarlierFine, "Nudge Clips Earlier, Fine", ALT_SHIFT, Key::ArrowLeft, S::Arrangement, "Ours: a quarter of the grid step."),
    row(A::NudgeLaterFine, "Nudge Clips Later, Fine", ALT_SHIFT, Key::ArrowRight, S::Arrangement, "Ours: a quarter of the grid step."),
    row(
        A::FadeInToCursor,
        "Fade In to Cursor",
        ALT,
        Key::OpenBracket,
        S::Arrangement,
        "Ours. Logic edits fades in the region inspector and Ableton by the handles; neither has a key. Fades the selected clips from their start to the cursor (the engine's Fade to Start).",
    ),
    row(
        A::FadeOutFromCursor,
        "Fade Out from Cursor",
        ALT,
        Key::CloseBracket,
        S::Arrangement,
        "Ours, the pair of Alt+[. Fades the selected clips from the cursor to their end (the engine's Fade to End).",
    ),
    row(A::Delete, "Delete", NONE, Key::Delete, S::Arrangement, "Clips; tracks only when picked by their header (Ableton)."),
    row(A::Delete, "Delete", NONE, Key::Backspace, S::Arrangement, "Same as Delete (laptops)."),
    row(
        A::SelectAll,
        "Select All Clips",
        CMD,
        Key::A,
        S::Arrangement,
        "Ableton. The piano roll's own Ctrl+A (notes) wins while it is active; Delete after it removes clips, never tracks.",
    ),
    row(A::SelectNone, "Select None", NONE, Key::Escape, S::Arrangement, "Ours; first cancels a marquee."),
    row(
        A::Rename,
        "Rename",
        CMD,
        Key::R,
        S::Arrangement,
        "Ableton: the selected clip, else the selected track. Logic records on Ctrl+R; R and F9 record here.",
    ),
    row(A::Rename, "Rename", NONE, Key::F2, S::Arrangement, "Windows' rename key; Cubase and Logic have none. Same as Ctrl+R."),
    row(A::RenameApply, "Apply Name", NONE, Key::Enter, S::Rename, "Also a click elsewhere."),
    row(A::RenameCancel, "Cancel Rename", NONE, Key::Escape, S::Rename, "All DAWs."),
    row(A::TrackHeightIn, "Increase All Track Heights", ALT, Key::Equals, S::Arrangement, "One preset per press."),
    row(A::TrackHeightIn, "Increase All Track Heights", ALT, Key::Plus, S::Arrangement, "Unshifted Plus."),
    row(A::TrackHeightOut, "Decrease All Track Heights", ALT, Key::Minus, S::Arrangement, "One preset per press."),
    row(A::ZoomIn, "Zoom In", NONE, Key::Plus, S::Arrangement, "Ableton wins over Cubase (H)."),
    row(A::ZoomIn, "Zoom In", NONE, Key::Equals, S::Arrangement, "The unshifted + key."),
    row(A::ZoomIn, "Zoom In", SHIFT, Key::Plus, S::Arrangement, "The + key where it takes Shift."),
    row(A::ZoomOut, "Zoom Out", NONE, Key::Minus, S::Arrangement, "Ableton wins over Cubase (G)."),
    row(A::Ungroup, "Ungroup", CMD_SHIFT, Key::G, S::Arrangement, "Ableton. Checked before Group."),
    row(A::Group, "Group Tracks", CMD, Key::G, S::Arrangement, "Ableton (Logic's Cmd+Shift+D makes a stack instead)."),
    row(A::TrackUp, "Move Track Up", ALT, Key::ArrowUp, S::Arrangement, "Ours."),
    row(A::TrackDown, "Move Track Down", ALT, Key::ArrowDown, S::Arrangement, "Ours."),
    row(
        A::ToggleAutomation,
        "Show Automation",
        NONE,
        Key::A,
        S::Arrangement,
        "Ableton (Automation Mode); here for the focused track. Logic's A shows all tracks' lanes.",
    ),
    row(A::GridNarrow, "Narrow Grid", CMD, Key::Num1, S::Arrangement, "Ableton. Pins the grid one division finer than the one in force."),
    row(A::GridWiden, "Widen Grid", CMD, Key::Num2, S::Arrangement, "Ableton. Pins the grid one division coarser."),
    row(A::GridTriplet, "Triplet Grid", CMD, Key::Num3, S::Arrangement, "Ableton. A 1/8 triplet grid is a third of a beat."),
    row(A::GridSnap, "Snap to Grid On / Off", CMD, Key::Num4, S::Arrangement, "Ableton. Shift still bypasses the snap for one drag."),
    // Mixer and device chain.
    row(A::ResetControl, "Reset Control Under Pointer", NONE, Key::Delete, S::Mixer, "Ableton (Delete resets a hovered control)."),
    row(A::ResetControl, "Reset Control Under Pointer", NONE, Key::Backspace, S::Mixer, "Same as Delete."),
    row(A::ReadoutApply, "Apply Typed Value", NONE, Key::Enter, S::Mixer, "While a readout is being typed."),
    row(
        A::ReadoutCancel,
        "Cancel Typing or MIDI Learn",
        NONE,
        Key::Escape,
        S::Mixer,
        "While a readout is being typed, or a mixer control waits for a controller (#97; a readout being typed keeps it).",
    ),
    // Audio editor (ADR 0067 decision 7.1).
    row(A::ClipEditorZoomIn, "Zoom In", NONE, Key::Plus, S::ClipEditor, "The arrangement's key; about the playhead when it is in view."),
    row(A::ClipEditorZoomIn, "Zoom In", NONE, Key::Equals, S::ClipEditor, "The unshifted + key."),
    row(A::ClipEditorZoomIn, "Zoom In", SHIFT, Key::Plus, S::ClipEditor, "The + key where it takes Shift."),
    row(A::ClipEditorZoomOut, "Zoom Out", NONE, Key::Minus, S::ClipEditor, "The arrangement's key; about the playhead when it is in view."),
    row(A::ClipEditorZoomToClip, "Zoom to Clip", NONE, Key::Z, S::ClipEditor, "Ableton (Z zooms to the selection; with none, to the clip)."),
    row(A::ClipEditorZoomBack, "Zoom Back", NONE, Key::X, S::ClipEditor, "Ableton: back to the view before Z."),
    row(A::ClipEditorPageEarlier, "Scroll Earlier a Page", NONE, Key::PageUp, S::ClipEditor, "One view width; a focused text field keeps the key."),
    row(A::ClipEditorPageLater, "Scroll Later a Page", NONE, Key::PageDown, S::ClipEditor, "One view width; a focused text field keeps the key."),
    row(A::ClipEditorTaller, "Taller Pane", ALT_SHIFT, Key::ArrowUp, S::ClipEditor, "Ours; 20 points, up to the window's limit."),
    row(A::ClipEditorShorter, "Shorter Pane", ALT_SHIFT, Key::ArrowDown, S::ClipEditor, "Ours; 20 points, down to 160."),
    row(A::ClipEditorLeave, "Return to the Arrangement", NONE, Key::Escape, S::ClipEditor, "Ours; the keyboard goes back to the arrangement."),
    // Piano roll.
    row(A::NotesFocus, "Focus Mode", NONE, Key::N, S::PianoRoll, "Ableton Live. Only the foreground clip is edited."),
    row(A::NotesClose, "Close Piano Roll", NONE, Key::Escape, S::PianoRoll, "Ours; first cancels a gesture."),
    row(A::NotesSelectAll, "Select All Notes", CMD, Key::A, S::PianoRoll, "All DAWs."),
    row(A::NotesDuplicate, "Duplicate Notes", CMD, Key::D, S::PianoRoll, "Ableton."),
    row(A::NotesQuantize, "Quantize", CMD, Key::U, S::PianoRoll, "Ableton wins over Cubase (Q)."),
    row(A::NotesTransposeUp, "Transpose Up an Octave", CMD, Key::ArrowUp, S::PianoRoll, "Cubase; checked before the arrow nudges."),
    row(A::NotesTransposeDown, "Transpose Down an Octave", CMD, Key::ArrowDown, S::PianoRoll, "Cubase; checked before the arrow nudges."),
    row(A::NotesOctaveUp, "Move Up an Octave", SHIFT, Key::ArrowUp, S::PianoRoll, "Ableton."),
    row(A::NotesOctaveDown, "Move Down an Octave", SHIFT, Key::ArrowDown, S::PianoRoll, "Ableton."),
    row(A::NotesUp, "Move Up a Semitone", NONE, Key::ArrowUp, S::PianoRoll, "All DAWs."),
    row(A::NotesDown, "Move Down a Semitone", NONE, Key::ArrowDown, S::PianoRoll, "All DAWs."),
    row(A::NotesEarlier, "Move Earlier by the Grid", NONE, Key::ArrowLeft, S::PianoRoll, "All DAWs."),
    row(A::NotesLater, "Move Later by the Grid", NONE, Key::ArrowRight, S::PianoRoll, "All DAWs."),
    row(A::NotesDelete, "Delete Notes", NONE, Key::Delete, S::PianoRoll, "All DAWs."),
    row(A::NotesDelete, "Delete Notes", NONE, Key::Backspace, S::PianoRoll, "Same as Delete."),
    row(
        A::NotesGridNarrow,
        "Narrow Grid",
        CMD,
        Key::Num1,
        S::PianoRoll,
        "Ableton, as in the arrangement; the piano roll keeps its own grid. Step entry's plain 1-6 are a different (exact) key.",
    ),
    row(A::NotesGridWiden, "Widen Grid", CMD, Key::Num2, S::PianoRoll, "Ableton. Pins the grid one division coarser."),
    row(A::NotesGridTriplet, "Triplet Grid", CMD, Key::Num3, S::PianoRoll, "Ableton. A 1/8 triplet grid is a third of a beat."),
    row(A::NotesGridSnap, "Snap to Grid On / Off", CMD, Key::Num4, S::PianoRoll, "Ableton. Notes then land where they are dropped."),
    row(
        A::NotesFold,
        "Fold to Scale On / Off",
        NONE,
        Key::F,
        S::PianoRoll,
        "Ableton Live (Fold). The Pitch menu's Fold to scale; it shows once Scale mode is on.",
    ),
    row(
        A::StepToggle,
        "Step Entry",
        NONE,
        Key::S,
        S::PianoRoll,
        "Ours (Logic's step input is a bar button; Ableton has none). MIDI notes then enter at the cursor.",
    ),
    row(
        A::StepRest,
        "Step Rest",
        NONE,
        Key::Period,
        S::Step,
        "Ours; Space stays Play/Stop, and Tab moves egui's focus (it then blocks every shortcut), so it cannot be the rest key.",
    ),
    row(
        A::StepTieRest,
        "Step Tie/Rest",
        NONE,
        Key::Enter,
        S::Step,
        "Tie held notes; otherwise rest. Optional Space binding applies only to the piano roll in step mode.",
    ),
    row(A::StepBack, "Step Back (Delete the Last Step)", NONE, Key::Backspace, S::Step, "Ours; wins over Delete Notes while Step is on."),
    row(
        A::StepCursorLeft,
        "Step Cursor Back",
        NONE,
        Key::ArrowLeft,
        S::Step,
        "Ours; moves one step without editing. Wins over Move Earlier while Step is on.",
    ),
    row(A::StepCursorRight, "Step Cursor Forward", NONE, Key::ArrowRight, S::Step, "Ours; wins over Move Later while Step is on."),
    row(A::StepHome, "Step Cursor to Clip Start", NONE, Key::Home, S::Step, "Ours; wins over Return to Zero while Step is on."),
    row(A::StepEnd, "Step Cursor to End of Material", NONE, Key::End, S::Step, "Ours; the end of the last entered step or note."),
    row(A::StepWhole, "Step Length: Whole", NONE, Key::Num1, S::Step, "Ours."),
    row(A::StepHalf, "Step Length: Half", NONE, Key::Num2, S::Step, "Ours."),
    row(A::StepQuarter, "Step Length: Quarter", NONE, Key::Num3, S::Step, "Ours."),
    row(A::StepEighth, "Step Length: Eighth", NONE, Key::Num4, S::Step, "Ours."),
    row(A::StepSixteenth, "Step Length: Sixteenth", NONE, Key::Num5, S::Step, "Ours."),
    row(A::StepThirtySecond, "Step Length: Thirty-Second", NONE, Key::Num6, S::Step, "Ours."),
    // Automation lanes (slice 7): only while points are selected, before the arrangement's Delete.
    row(A::DeletePoints, "Delete Selected Points", NONE, Key::Delete, S::Automation, "All DAWs. Without selected points Delete takes clips."),
    row(A::DeletePoints, "Delete Selected Points", NONE, Key::Backspace, S::Automation, "Same as Delete."),
    row(A::DeselectPoints, "Deselect Points", NONE, Key::Escape, S::Automation, "Ours; a click on a clip or empty lane does the same."),
    row(A::PickerPickFirst, "Pick First Match", NONE, Key::Enter, S::Automation, "In the lane picker's search field."),
    // Window > MIDI Mappings (#142): the draft row's target search and the typed sources.
    row(
        A::MappingApply,
        "Pick First Target or Apply Source",
        NONE,
        Key::Enter,
        S::MidiMappings,
        "In the target search: the first match. In a typed source: stores it (leaving the field does too).",
    ),
    row(
        A::MappingCancel,
        "Close Picker, Revert Source or Discard Row",
        NONE,
        Key::Escape,
        S::MidiMappings,
        "Ours. Closes the target picker first, then discards an empty draft row; in a typed source, puts it back.",
    ),
    // Browser.
    row(
        A::BrowserCancel,
        "Cancel Drag, Add Folder, Import or Preview",
        NONE,
        Key::Escape,
        S::Browser,
        "Ours. After the piano roll's and automation's Escape, before Select None: with the piano roll open or points selected, the first Escape goes to them and a second stops a preview.",
    ),
    row(A::BrowserAddFolder, "Add the Typed Folder", NONE, Key::Enter, S::Browser, "In the Add Folder field."),
    // Dialogs.
    row(A::DialogConfirm, "Confirm", NONE, Key::Enter, S::Dialog, "Delete Tracks."),
    row(A::DialogCancel, "Cancel", NONE, Key::Escape, S::Dialog, "Every dialog."),
    // Device editors (326-M).
    row(
        A::CloseEditor,
        "Close Editor",
        NONE,
        Key::Escape,
        S::Editor,
        "Ours: Escape closes the device window last clicked or opened; a value being typed or an open list keeps it.",
    ),
    // The search box (#972).
    row(A::Search, "Search", CMD, Key::F, S::Global, "The find key everywhere; Ableton's browser search. Finds commands, tracks and clips."),
    row(A::Search, "Search", CMD, Key::K, S::Global, "The key command palettes share."),
    row(A::SearchNext, "Next Result", NONE, Key::ArrowDown, S::Search, "As in a menu."),
    row(A::SearchPrevious, "Previous Result", NONE, Key::ArrowUp, S::Search, "As in a menu."),
    row(A::SearchTake, "Take Result", NONE, Key::Enter, S::Search, "Runs the command, or selects the track or clip and scrolls to it."),
    row(A::SearchClose, "Close Search", NONE, Key::Escape, S::Search, "Clears the box and gives the keyboard back."),
    // Menus.
    row(
        A::OpenContextMenu,
        "Open Context Menu",
        SHIFT,
        Key::F10,
        S::Global,
        "Windows, GNOME and KDE: on the focused control, its right-click menu (A on a track header: the automation mode). macOS has no such key.",
    ),
    // Help.
    row(
        A::ToggleInfo,
        "Info Panel",
        SHIFT,
        Key::Questionmark,
        S::Global,
        "Ableton (Info View) and Logic (Quick Help) agree on Shift+?: a panel explaining the control under the pointer.",
    ),
    row(A::ToggleInfo, "Info Panel", SHIFT, Key::Slash, S::Global, "The same key where the layout reports it as Shift+/."),
];

/// The rows of `action`, in table order.
pub fn rows(action: Action) -> impl Iterator<Item = &'static Shortcut> {
    TABLE.iter().filter(move |s| s.action == action)
}

/// Consume both press and release edges of `action`, excluding OS key repeat.
pub fn edges(ctx: &egui::Context, action: Action) -> Vec<bool> {
    // A modal open or opening holds the keys (#770).
    if crate::modal::up(ctx) {
        return Vec::new();
    }
    ctx.input_mut(|i| {
        let mut edges = Vec::new();
        i.events.retain(|event| {
            if let egui::Event::Key { key, pressed, repeat, modifiers, .. } = event
                && rows(action).any(|s| s.key == *key && modifiers.matches_exact(s.mods))
            {
                if !repeat {
                    edges.push(*pressed);
                }
                false
            } else {
                true
            }
        });
        edges
    })
}

/// Consume a press of any of `action`'s keys. The held modifiers must be exactly the row's.
pub fn pressed(ctx: &egui::Context, action: Action) -> bool {
    // A modal (open or opening, #770) owns its keys before editor and arrangement handlers can
    // consume them.
    if crate::modal::up(ctx) && rows(action).all(|s| s.scope != Scope::Dialog) {
        return false;
    }
    // An open popup (a menu, a dropdown's list) owns the keyboard, as system menus do: the
    // arrangement's, the editors' and the app's shortcuts wait until it closes, and the keys stay
    // for the popup. A device editor's and the Sampler's scopes take theirs and drop them.
    if egui::Popup::is_any_open(ctx) && rows(action).all(|s| popup_holds(s.scope)) {
        return false;
    }
    if matches!(action, Action::TrackHeightIn | Action::TrackHeightOut) {
        return ctx.input_mut(|i| {
            let mut hit = false;
            i.events.retain(|e| {
                if let egui::Event::Key { key, pressed: true, repeat, modifiers, .. } = e
                    && rows(action).any(|s| s.key == *key && modifiers.matches_exact(s.mods))
                {
                    hit |= !repeat;
                    false
                } else {
                    true
                }
            });
            hit
        });
    }
    // An open popup (a menu, a combo or preset list) gets Escape first: it closes, and the key is
    // not also an action (Select None, Cancel).
    if egui::Popup::is_any_open(ctx) && rows(action).any(|s| s.key == Key::Escape) {
        return false;
    }
    ctx.input_mut(|i| rows(action).fold(false, |hit, s| hit | (i.modifiers.matches_exact(s.mods) && i.consume_key(s.mods, s.key))))
}

/// Whether an open popup holds `scope`'s keys: every scope but a modal's, a name being typed, the
/// device editor window's and the Sampler's (those consume their keys under a popup and do
/// nothing with them, so the keys never fall through), and the search box's, whose list is a popup.
fn popup_holds(scope: Scope) -> bool {
    !matches!(scope, Scope::Dialog | Scope::Rename | Scope::Editor | Scope::Sampler | Scope::SamplerSlices | Scope::SamplerInstrument | Scope::Search)
}

/// The only opt-in override: click the key cell to switch between Enter and Space.
/// Its handler is scoped to the focused piano roll while step entry is on.
pub fn step_tie_rest_selector(ui: &mut egui::Ui, space: &mut bool) -> egui::Response {
    let response = ui
        .button(if *space { "Space" } else { "Enter" })
        .on_hover_text("Click to choose Enter or Space for Step Tie/Rest. Space stays Play/Stop outside the focused step piano roll.");
    if response.clicked() {
        *space = !*space;
    }
    response
}

/// Consume both edges, excluding OS repeat: the step controller owns hold timing.
/// The optional Space override is only called by the focused step piano roll.
pub fn step_control_edges(ctx: &egui::Context, action: Action, space: bool) -> Vec<bool> {
    if crate::modal::up(ctx) {
        return Vec::new();
    }
    let key = if space { Key::Space } else { rows(action).next().map_or(Key::Enter, |s| s.key) };
    ctx.input_mut(|i| {
        let mut edges = Vec::new();
        i.events.retain(|event| {
            if let egui::Event::Key { key: event_key, pressed, repeat, modifiers, .. } = event
                && *event_key == key
                && (!pressed || modifiers.matches_exact(NONE))
            {
                if !repeat {
                    edges.push(*pressed);
                }
                false
            } else {
                true
            }
        });
        edges
    })
}

/// Was one of `action`'s keys pressed this frame (not consumed; modifiers ignored, for fields
/// and dialogs that read Enter and Escape).
pub fn hit(i: &egui::InputState, action: Action) -> bool {
    rows(action).any(|s| i.key_pressed(s.key))
}

/// Was one of `action`'s keys pressed this frame, read from the raw events, so a key another
/// handler consumed earlier in the frame still counts (a text field gives its focus up on Escape
/// before a window's keys run, and the window may take the key).
pub fn hit_raw(i: &egui::InputState, action: Action) -> bool {
    rows(action).any(|s| i.raw.events.iter().any(|e| matches!(e, egui::Event::Key { key, pressed: true, .. } if *key == s.key)))
}

fn key_name(k: Key) -> &'static str {
    match k {
        Key::ArrowUp => "Up",
        Key::ArrowDown => "Down",
        Key::ArrowLeft => "Left",
        Key::ArrowRight => "Right",
        Key::Plus => "+",
        Key::Minus => "-",
        Key::Equals => "=",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Questionmark => "?",
        Key::Slash => "/",
        other => other.name(),
    }
}

/// `Ctrl+Shift+Z`: a row's keys as the menus and the shortcuts window show them.
pub fn text(s: &Shortcut) -> String {
    let mut out = String::new();
    if s.mods.command || s.mods.ctrl || s.mods.mac_cmd {
        out.push_str("Ctrl+");
    }
    if s.mods.alt {
        out.push_str("Alt+");
    }
    if s.mods.shift {
        out.push_str("Shift+");
    }
    // A bare "+" reads fine, but "Shift++" does not: with a modifier the key is spelled out.
    let any_mod = s.mods.command || s.mods.ctrl || s.mods.mac_cmd || s.mods.alt || s.mods.shift;
    out.push_str(if any_mod && s.key == Key::Plus { "Plus" } else { key_name(s.key) });
    out
}

/// The menu text of `action`: its first row's keys.
pub fn label(action: Action) -> String {
    rows(action).next().map(text).unwrap_or_default()
}

/// The table filtered by `query` (action, keys, scope or note; case-insensitive), by scope.
pub fn filtered(query: &str) -> Vec<(Scope, Vec<&'static Shortcut>)> {
    let q = query.trim().to_lowercase();
    Scope::ALL
        .iter()
        .map(|sc| {
            let rows = TABLE
                .iter()
                .filter(|s| s.scope == *sc)
                .filter(|s| {
                    q.is_empty()
                        || [s.label.to_lowercase(), text(s).to_lowercase(), sc.label().to_lowercase(), s.note.to_lowercase()]
                            .iter()
                            .any(|t| t.contains(&q))
                })
                .collect::<Vec<_>>();
            (*sc, rows)
        })
        .filter(|(_, r)| !r.is_empty())
        .collect()
}
