//! Image / media allowlists (port of `shared/attachments/*-formats.ts`).

/// An accepted image format (`AcceptedImageFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedImageFormat {
  pub mime: &'static str,
  pub ext: &'static str,
}

/// `ACCEPTED_IMAGE_FORMATS`, in order. SVG is deliberately absent (ADR-013).
pub const ACCEPTED_IMAGE_FORMATS: [AcceptedImageFormat; 6] = [
  AcceptedImageFormat {
    mime: "image/png",
    ext: "png",
  },
  AcceptedImageFormat {
    mime: "image/jpeg",
    ext: "jpg",
  },
  AcceptedImageFormat {
    mime: "image/gif",
    ext: "gif",
  },
  AcceptedImageFormat {
    mime: "image/webp",
    ext: "webp",
  },
  AcceptedImageFormat {
    mime: "image/avif",
    ext: "avif",
  },
  AcceptedImageFormat {
    mime: "image/bmp",
    ext: "bmp",
  },
];

pub fn accepted_image_format_for(mime: &str) -> Option<AcceptedImageFormat> {
  ACCEPTED_IMAGE_FORMATS
    .iter()
    .copied()
    .find(|format| format.mime == mime)
}

/// An accepted audio/video format (`AcceptedMediaFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AcceptedMediaFormat {
  pub mime: &'static str,
  pub ext: &'static str,
  pub media_type: &'static str,
}

/// `ACCEPTED_MEDIA_FORMATS`, in order.
pub const ACCEPTED_MEDIA_FORMATS: [AcceptedMediaFormat; 11] = [
  AcceptedMediaFormat {
    mime: "audio/mpeg",
    ext: "mp3",
    media_type: "audio",
  },
  AcceptedMediaFormat {
    mime: "audio/wav",
    ext: "wav",
    media_type: "audio",
  },
  AcceptedMediaFormat {
    mime: "audio/ogg",
    ext: "ogg",
    media_type: "audio",
  },
  AcceptedMediaFormat {
    mime: "audio/flac",
    ext: "flac",
    media_type: "audio",
  },
  AcceptedMediaFormat {
    mime: "audio/aac",
    ext: "aac",
    media_type: "audio",
  },
  AcceptedMediaFormat {
    mime: "audio/mp4",
    ext: "m4a",
    media_type: "audio",
  },
  AcceptedMediaFormat {
    mime: "audio/webm",
    ext: "weba",
    media_type: "audio",
  },
  AcceptedMediaFormat {
    mime: "video/mp4",
    ext: "mp4",
    media_type: "video",
  },
  AcceptedMediaFormat {
    mime: "video/webm",
    ext: "webm",
    media_type: "video",
  },
  AcceptedMediaFormat {
    mime: "video/ogg",
    ext: "ogv",
    media_type: "video",
  },
  AcceptedMediaFormat {
    mime: "video/quicktime",
    ext: "mov",
    media_type: "video",
  },
];

pub fn accepted_media_format_for(mime: &str) -> Option<AcceptedMediaFormat> {
  ACCEPTED_MEDIA_FORMATS
    .iter()
    .copied()
    .find(|format| format.mime == mime.to_ascii_lowercase())
}
