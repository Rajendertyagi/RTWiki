use super::*;

/// Canonical page types (`PAGE_TYPES` in `schemas/pages.ts`, in order).
/// `mindmap` is deliberately absent: migration 010 rewrites surviving
/// rows to `diagram`, so a stored `mindmap` is corruption, not a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PageType {
  #[serde(rename = "rich")]
  Rich,
  #[serde(rename = "html")]
  Html,
  #[serde(rename = "diagram")]
  Diagram,
  #[serde(rename = "markdown")]
  Markdown,
  #[serde(rename = "code")]
  Code,
  #[serde(rename = "file")]
  File,
  #[serde(rename = "render")]
  Render,
}

impl Default for PageType {
  fn default() -> Self {
    PageType::Rich
  }
}

impl PageType {
  /// Every page type, in `PAGE_TYPES` order.
  pub const ALL: [PageType; 7] = [
    PageType::Rich,
    PageType::Html,
    PageType::Diagram,
    PageType::Markdown,
    PageType::Code,
    PageType::File,
    PageType::Render,
  ];

  /// The stored string (`rich`, `html`, …).
  pub fn as_str(&self) -> &'static str {
    match self {
      PageType::Rich => "rich",
      PageType::Html => "html",
      PageType::Diagram => "diagram",
      PageType::Markdown => "markdown",
      PageType::Code => "code",
      PageType::File => "file",
      PageType::Render => "render",
    }
  }

  /// Exact-match parse; `None` for anything outside the union. Mirrors
  /// the `isPageType` runtime guard.
  pub fn from_str_exact(value: &str) -> Option<PageType> {
    PageType::ALL.iter().copied().find(|t| t.as_str() == value)
  }

  /// [`PageType::from_str_exact`] as a typed error (Bun's
  /// `UnknownPageTypeError`).
  pub fn parse(value: &str) -> Result<PageType, PageError> {
    PageType::from_str_exact(value)
      .ok_or_else(|| PageError::UnknownPageType(value.to_string()))
  }
}

/// Runtime guard mirroring `isPageType(value: unknown)`.
pub fn is_page_type(value: &str) -> bool {
  PageType::from_str_exact(value).is_some()
}

// ---------------------------------------------------------------------------
// Note identity (single source: `schemas/note-identity.ts`)
// ---------------------------------------------------------------------------

/// Per-page identity icons (`NOTE_ICONS`, in order). `NULL` in storage
/// means unset; there is no sentinel string and no SQL CHECK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteIcon {
  #[serde(rename = "note")]
  Note,
  #[serde(rename = "book")]
  Book,
  #[serde(rename = "star")]
  Star,
  #[serde(rename = "heart")]
  Heart,
  #[serde(rename = "idea")]
  Idea,
  #[serde(rename = "question")]
  Question,
  #[serde(rename = "warning")]
  Warning,
  #[serde(rename = "check")]
  Check,
  #[serde(rename = "code")]
  Code,
  #[serde(rename = "file")]
  File,
  #[serde(rename = "folder")]
  Folder,
  #[serde(rename = "calendar")]
  Calendar,
  #[serde(rename = "link")]
  Link,
  #[serde(rename = "photo")]
  Photo,
  #[serde(rename = "music")]
  Music,
  #[serde(rename = "rocket")]
  Rocket,
}

impl NoteIcon {
  /// Every icon, in `NOTE_ICONS` order.
  pub const ALL: [NoteIcon; 16] = [
    NoteIcon::Note,
    NoteIcon::Book,
    NoteIcon::Star,
    NoteIcon::Heart,
    NoteIcon::Idea,
    NoteIcon::Question,
    NoteIcon::Warning,
    NoteIcon::Check,
    NoteIcon::Code,
    NoteIcon::File,
    NoteIcon::Folder,
    NoteIcon::Calendar,
    NoteIcon::Link,
    NoteIcon::Photo,
    NoteIcon::Music,
    NoteIcon::Rocket,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      NoteIcon::Note => "note",
      NoteIcon::Book => "book",
      NoteIcon::Star => "star",
      NoteIcon::Heart => "heart",
      NoteIcon::Idea => "idea",
      NoteIcon::Question => "question",
      NoteIcon::Warning => "warning",
      NoteIcon::Check => "check",
      NoteIcon::Code => "code",
      NoteIcon::File => "file",
      NoteIcon::Folder => "folder",
      NoteIcon::Calendar => "calendar",
      NoteIcon::Link => "link",
      NoteIcon::Photo => "photo",
      NoteIcon::Music => "music",
      NoteIcon::Rocket => "rocket",
    }
  }

  /// Exact-match parse; `None` outside the allowlist (`isNoteIcon`).
  pub fn from_str_exact(value: &str) -> Option<NoteIcon> {
    NoteIcon::ALL.iter().copied().find(|i| i.as_str() == value)
  }

  /// [`NoteIcon::from_str_exact`] as a typed error (Bun's
  /// `UnknownNoteIdentityError`).
  pub fn parse(value: &str) -> Result<NoteIcon, PageError> {
    NoteIcon::from_str_exact(value)
      .ok_or_else(|| PageError::UnknownNoteIdentity(value.to_string()))
  }
}

/// Runtime guard mirroring `isNoteIcon(value: unknown)`.
pub fn is_note_icon(value: &str) -> bool {
  NoteIcon::from_str_exact(value).is_some()
}

/// Per-page identity colours (`NOTE_COLORS`, in order): Mantine theme
/// colour names, not raw hex.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteColor {
  #[serde(rename = "gray")]
  Gray,
  #[serde(rename = "red")]
  Red,
  #[serde(rename = "pink")]
  Pink,
  #[serde(rename = "grape")]
  Grape,
  #[serde(rename = "violet")]
  Violet,
  #[serde(rename = "blue")]
  Blue,
  #[serde(rename = "cyan")]
  Cyan,
  #[serde(rename = "teal")]
  Teal,
  #[serde(rename = "green")]
  Green,
  #[serde(rename = "lime")]
  Lime,
  #[serde(rename = "yellow")]
  Yellow,
  #[serde(rename = "orange")]
  Orange,
}

impl NoteColor {
  /// Every colour, in `NOTE_COLORS` order.
  pub const ALL: [NoteColor; 12] = [
    NoteColor::Gray,
    NoteColor::Red,
    NoteColor::Pink,
    NoteColor::Grape,
    NoteColor::Violet,
    NoteColor::Blue,
    NoteColor::Cyan,
    NoteColor::Teal,
    NoteColor::Green,
    NoteColor::Lime,
    NoteColor::Yellow,
    NoteColor::Orange,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      NoteColor::Gray => "gray",
      NoteColor::Red => "red",
      NoteColor::Pink => "pink",
      NoteColor::Grape => "grape",
      NoteColor::Violet => "violet",
      NoteColor::Blue => "blue",
      NoteColor::Cyan => "cyan",
      NoteColor::Teal => "teal",
      NoteColor::Green => "green",
      NoteColor::Lime => "lime",
      NoteColor::Yellow => "yellow",
      NoteColor::Orange => "orange",
    }
  }

  /// Exact-match parse; `None` outside the allowlist (`isNoteColor`).
  pub fn from_str_exact(value: &str) -> Option<NoteColor> {
    NoteColor::ALL.iter().copied().find(|c| c.as_str() == value)
  }

  /// [`NoteColor::from_str_exact`] as a typed error (Bun's
  /// `UnknownNoteIdentityError`).
  pub fn parse(value: &str) -> Result<NoteColor, PageError> {
    NoteColor::from_str_exact(value)
      .ok_or_else(|| PageError::UnknownNoteIdentity(value.to_string()))
  }
}

/// Runtime guard mirroring `isNoteColor(value: unknown)`.
pub fn is_note_color(value: &str) -> bool {
  NoteColor::from_str_exact(value).is_some()
}

// ---------------------------------------------------------------------------
// Recovery value sets (types only this round; `schemas/recovery.ts`)
// ---------------------------------------------------------------------------
