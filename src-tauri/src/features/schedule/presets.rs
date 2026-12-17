//! Built-in schedule presets (Phase 5 Round A) — port of
//! `src/shared/schedule/presets.ts`.
//!
//! Read-only application constants, never stored in the database and
//! never editable or deletable by the user; custom presets (persisted
//! via the API) are merged with these for display. Every period
//! carries the default period notifications, as Bun's constants do.

use super::models::{
  default_period_notifications, PeriodTemplate, RecurrenceKind, SchedulePreset, SchedulePresetData,
};

fn period(
  title: &str,
  weekdays: &[i64],
  start_time: &str,
  end_time: &str,
  category: &str,
  color: &str,
) -> PeriodTemplate {
  PeriodTemplate {
    title: title.to_string(),
    recurrence_kind: RecurrenceKind::Weekly,
    weekdays: Some(weekdays.to_vec()),
    date: None,
    start_time: start_time.to_string(),
    end_time: end_time.to_string(),
    category: Some(category.to_string()),
    color: Some(color.to_string()),
    notes: None,
    linked_page_id: None,
    notifications: Some(default_period_notifications()),
  }
}

/// The three built-in presets (`BUILTIN_PRESETS`, `presets.ts:9-119`),
/// in Bun's order.
pub fn builtin_presets() -> Vec<SchedulePreset> {
  vec![
    SchedulePreset {
      id: "builtin:blank".to_string(),
      name: "Blank timetable".to_string(),
      data: SchedulePresetData::default(),
      builtin: true,
      created_at: None,
      updated_at: None,
    },
    SchedulePreset {
      id: "builtin:school".to_string(),
      name: "School study week".to_string(),
      data: SchedulePresetData {
        periods: vec![
          period(
            "Mathematics",
            &[1, 2, 3, 4, 5],
            "09:00",
            "10:00",
            "Subject",
            "blue",
          ),
          period(
            "English",
            &[1, 2, 3, 4, 5],
            "10:00",
            "11:00",
            "Subject",
            "grape",
          ),
          period("Science", &[1, 3, 5], "11:00", "12:00", "Subject", "teal"),
          period(
            "Revision",
            &[1, 2, 3, 4, 5],
            "16:00",
            "17:30",
            "Revision",
            "orange",
          ),
        ],
        reminders: Vec::new(),
      },
      builtin: true,
      created_at: None,
      updated_at: None,
    },
    SchedulePreset {
      id: "builtin:exam".to_string(),
      name: "Exam revision week".to_string(),
      data: SchedulePresetData {
        periods: vec![
          period(
            "Morning revision",
            &[1, 2, 3, 4, 5, 6],
            "08:00",
            "10:00",
            "Revision",
            "violet",
          ),
          period(
            "Practice papers",
            &[1, 2, 3, 4, 5, 6],
            "10:30",
            "12:30",
            "Practice",
            "indigo",
          ),
          period(
            "Evening review",
            &[1, 2, 3, 4, 5, 6],
            "18:00",
            "19:30",
            "Review",
            "cyan",
          ),
        ],
        reminders: Vec::new(),
      },
      builtin: true,
      created_at: None,
      updated_at: None,
    },
  ]
}

/// The built-in preset with this id (`getBuiltinPreset`,
/// `presets.ts:121-123`): the apply source's `key` is matched against
/// the preset `id`, so it must be `builtin:blank`/`builtin:school`/
/// `builtin:exam` verbatim.
pub fn get_builtin_preset(key: &str) -> Option<SchedulePreset> {
  builtin_presets()
    .into_iter()
    .find(|preset| preset.id == key)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn builtin_presets_match_bun_constants() {
    let presets = builtin_presets();
    assert_eq!(presets.len(), 3);
    assert_eq!(presets[0].id, "builtin:blank");
    assert_eq!(presets[0].name, "Blank timetable");
    assert!(presets[0].data.periods.is_empty());
    assert!(presets[0].data.reminders.is_empty());
    assert!(presets.iter().all(|p| p.builtin));
    assert!(presets
      .iter()
      .all(|p| p.created_at.is_none() && p.updated_at.is_none()));

    let school = &presets[1];
    assert_eq!(school.name, "School study week");
    assert_eq!(school.data.periods.len(), 4);
    assert_eq!(school.data.periods[0].title, "Mathematics");
    assert_eq!(school.data.periods[0].weekdays, Some(vec![1, 2, 3, 4, 5]));
    assert_eq!(school.data.periods[2].weekdays, Some(vec![1, 3, 5]));
    assert_eq!(school.data.periods[3].end_time, "17:30");

    let exam = &presets[2];
    assert_eq!(exam.name, "Exam revision week");
    assert_eq!(exam.data.periods.len(), 3);
    assert_eq!(exam.data.periods[0].weekdays, Some(vec![1, 2, 3, 4, 5, 6]));

    assert!(get_builtin_preset("builtin:school").is_some());
    assert!(
      get_builtin_preset("school").is_none(),
      "the key is the full id"
    );
    assert!(get_builtin_preset("builtin:nope").is_none());
  }
}
