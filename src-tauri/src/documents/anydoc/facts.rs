//! Inline/block walk over anydoc's document model: collects plain text and
//! image alt/unavailable facts for extraction.

use anydoc::model::{Block, CellSlot, ImageSource, Inline};
use std::collections::HashMap;

/// Collect plain text and image alt/unavailable facts from inline runs.
pub(super) struct WalkFacts {
  pub(super) alt_by_asset: HashMap<usize, String>,
  pub(super) unavailable_images: usize,
}

pub(super) fn collect_inline_facts(inlines: &[Inline], facts: &mut WalkFacts) {
  for inline in inlines {
    match inline {
      Inline::Link { content, .. } => collect_inline_facts(content, facts),
      Inline::Image { alt, source } => match source {
        ImageSource::Asset(id) => {
          facts
            .alt_by_asset
            .entry(id.0)
            .or_insert_with(|| alt.clone());
        }
        ImageSource::Unavailable => facts.unavailable_images += 1,
        ImageSource::External(_) => {}
      },
      _ => {}
    }
  }
}

/// Alt text for an extracted image, in Bun's shape: the first occurrence
/// for an asset wins, and an empty string is reported as `None` (Bun's
/// `altText ?? null`) rather than `Some("")`.
pub(super) fn alt_text_for(facts: &WalkFacts, asset_id: usize) -> Option<String> {
  facts
    .alt_by_asset
    .get(&asset_id)
    .cloned()
    .filter(|alt| !alt.is_empty())
}

pub(super) fn collect_block_facts(blocks: &[Block], facts: &mut WalkFacts) {
  for block in blocks {
    match block {
      Block::Heading { content, .. } | Block::Paragraph(content) => {
        collect_inline_facts(content, facts)
      }
      Block::List(list) => {
        for item in &list.items {
          collect_block_facts(&item.blocks, facts);
        }
      }
      Block::Table(table) => {
        for row in &table.grid {
          for slot in row {
            if let CellSlot::Origin(cell) = slot {
              collect_block_facts(&cell.blocks, facts);
            }
          }
        }
      }
      Block::BlockQuote(blocks) => collect_block_facts(blocks, facts),
      _ => {}
    }
  }
}
