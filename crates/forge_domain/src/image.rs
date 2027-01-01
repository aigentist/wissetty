use base64::Engine;
use derive_getters::Getters;
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Debug, Serialize, Deserialize, Getters, PartialEq, Eq, Hash)]
pub struct Image {
    url: String,
    mime_type: String,
    /// Size of the file before and after it was reduced to the size limit.
    /// Only the message for the user needs it, so it is not stored.
    #[serde(skip)]
    reduction: Option<(u64, u64)>,
}

impl Image {
    pub fn new_bytes(content: Vec<u8>, mime_type: impl ToString) -> Self {
        let mime_type = mime_type.to_string();
        let base64_encoded = base64::engine::general_purpose::STANDARD.encode(&content);
        Self::new_base64(base64_encoded, mime_type)
    }

    /// Tells whether the content is a PDF document instead of a picture.
    /// Providers expect a PDF in another form than an image.
    pub fn is_pdf(&self) -> bool {
        self.mime_type == "application/pdf"
    }

    // Returns the base64 image without the prefix.
    pub fn data(&self) -> &str {
        self.url
            .strip_prefix(&format!("data:{};base64,", self.mime_type))
            .unwrap_or(&self.url)
    }

    pub fn new_base64(base64_encoded: String, mime_type: impl ToString) -> Self {
        let mime_type = mime_type.to_string();
        let content = format!("data:{mime_type};base64,{base64_encoded}");
        Self { url: content, mime_type, reduction: None }
    }

    /// Notes that the image is smaller than its file.
    ///
    /// # Arguments
    ///
    /// * `before` - Size of the file in bytes
    /// * `after` - Size of this image in bytes
    pub fn reduced(mut self, before: u64, after: u64) -> Self {
        self.reduction = Some((before, after));
        self
    }

    /// Returns the message for the user when the image was reduced.
    ///
    /// # Arguments
    ///
    /// * `name` - Name of the file to show
    pub fn reduction_notice(&self, name: &str) -> Option<String> {
        self.reduction.map(|(before, after)| {
            format!(
                "Image {name} reduced from {} to {}, small text may be hard to read",
                format_size(before),
                format_size(after)
            )
        })
    }
}

fn format_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    if bytes < KIB * KIB {
        format!("{} KiB", bytes.div_ceil(KIB))
    } else {
        format!("{:.1} MiB", bytes as f64 / (KIB * KIB) as f64)
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn test_reduction_notice_names_both_sizes() {
        let fixture = Image::new_base64("AAAA".to_string(), "image/jpeg");

        let actual = [
            fixture.reduction_notice("a.png"),
            fixture
                .reduced(3_145_728, 245_000)
                .reduction_notice("a.png"),
        ];

        let expected = [
            None,
            Some(
                "Image a.png reduced from 3.0 MiB to 240 KiB, small text may be hard to read"
                    .to_string(),
            ),
        ];
        assert_eq!(actual, expected);
    }

    #[test]
    fn test_reduction_is_not_stored() {
        let fixture = Image::new_base64("AAAA".to_string(), "image/jpeg");

        let actual = serde_json::to_value(fixture.clone().reduced(2, 1)).unwrap();

        let expected = serde_json::to_value(fixture).unwrap();
        assert_eq!(actual, expected);
    }
}
