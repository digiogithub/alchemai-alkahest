//! Inkling 2 Mini's special tokens: texts and ids.
//!
//! Ids checked against the tokenizer exported by `strata-inkling --export-tokenizer`
//! (`tokenizer.hf.json`: o200k byte-level BPE, 199,998 base tokens plus 60 added ones, vocabulary
//! 200,058) and against Strata's `tools/inkling_tokenizer.py` (`DEFAULT_BOS`, `DEFAULT_EOS`,
//! `DEFAULT_PAD`) and `serve/inkling_kind.py` (`IMAGE_PAD_TOKEN`).
//! [`crate::InklingTokenizer::from_file`] verifies every id listed here when it loads a file.

/// `<|begin_of_text|>`. Strata does not prepend it (`add_bos_token: false`); the template does not
/// write it either.
pub const BOS_ID: u32 = 200_028;
/// `<|content_model_end_sampling|>`: the end of the model's turn and the engine's EOS.
pub const EOS_ID: u32 = 200_006;
/// `<|endoftext|>`: padding, also a stop token.
pub const PAD_ID: u32 = 199_999;
/// `<|unused_200054|>`: the placeholder the template writes for an image.
pub const IMAGE_PAD_ID: u32 = 200_054;
/// Vocabulary size of Inkling 2 Mini (base plus added tokens).
pub const VOCAB_SIZE: usize = 200_058;

/// `<|begin_of_text|>`.
pub const BEGIN_OF_TEXT: &str = "<|begin_of_text|>";
/// `<|endoftext|>`.
pub const ENDOFTEXT: &str = "<|endoftext|>";
/// `<|message_user|>`: opens a user turn.
pub const MESSAGE_USER: &str = "<|message_user|>";
/// `<|message_model|>`: opens a model (assistant) turn.
pub const MESSAGE_MODEL: &str = "<|message_model|>";
/// `<|message_system|>`: opens a system turn.
pub const MESSAGE_SYSTEM: &str = "<|message_system|>";
/// `<|message_tool|>`: opens a tool-result turn.
pub const MESSAGE_TOOL: &str = "<|message_tool|>";
/// `<|content_text|>`: visible text.
pub const CONTENT_TEXT: &str = "<|content_text|>";
/// `<|content_image|>`: an image block.
pub const CONTENT_IMAGE: &str = "<|content_image|>";
/// `<|content_thinking|>`: hidden reasoning.
pub const CONTENT_THINKING: &str = "<|content_thinking|>";
/// `<|content_model_end_sampling|>`: end of the model's turn (EOS).
pub const CONTENT_MODEL_END_SAMPLING: &str = "<|content_model_end_sampling|>";
/// `<|end_message|>`: closes one message block.
pub const END_MESSAGE: &str = "<|end_message|>";
/// `<|content_tool_error|>`: a text block the model may open; read as text.
pub const CONTENT_TOOL_ERROR: &str = "<|content_tool_error|>";
/// `<|content_xml|>`: an XML block (the template's tool declarations; a tool call in XML form).
pub const CONTENT_XML: &str = "<|content_xml|>";
/// `<|content_invoke_tool_json|>`: a tool call as `{"name": ..., "args": {...}}`.
pub const CONTENT_INVOKE_TOOL_JSON: &str = "<|content_invoke_tool_json|>";
/// `<|content_invoke_tool_text|>`: a tool call in free text form.
pub const CONTENT_INVOKE_TOOL_TEXT: &str = "<|content_invoke_tool_text|>";
/// `<|unused_200054|>`: the image placeholder.
pub const IMAGE_PAD: &str = "<|unused_200054|>";

/// Every special token text with its id that the template writes or the model emits, as
/// `(text, id)`. Used to verify a tokenizer file and as the default literal list when no
/// tokenizer is at hand.
pub const KNOWN: &[(&str, u32)] = &[
    (ENDOFTEXT, 199_999),
    (MESSAGE_USER, 200_000),
    (MESSAGE_MODEL, 200_001),
    (MESSAGE_SYSTEM, 200_002),
    (MESSAGE_TOOL, 200_003),
    (CONTENT_TEXT, 200_004),
    (CONTENT_IMAGE, 200_005),
    (CONTENT_MODEL_END_SAMPLING, 200_006),
    (CONTENT_THINKING, 200_008),
    (END_MESSAGE, 200_010),
    (CONTENT_TOOL_ERROR, 200_022),
    (CONTENT_XML, 200_024),
    (BEGIN_OF_TEXT, 200_028),
    (CONTENT_INVOKE_TOOL_JSON, 200_049),
    (IMAGE_PAD, 200_054),
    (CONTENT_INVOKE_TOOL_TEXT, 200_057),
];

/// The special tokens that drive the output dialect ([`crate::dialect`]): the channel markers of
/// a model turn and the two end-of-sampling tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelTag {
    /// `<|message_model|>`.
    MessageModel,
    /// `<|content_thinking|>`.
    ContentThinking,
    /// `<|content_text|>`.
    ContentText,
    /// `<|content_tool_error|>`.
    ContentToolError,
    /// `<|content_invoke_tool_json|>`.
    ContentInvokeToolJson,
    /// `<|content_invoke_tool_text|>`.
    ContentInvokeToolText,
    /// `<|content_xml|>`.
    ContentXml,
    /// `<|end_message|>`.
    EndMessage,
    /// `<|content_model_end_sampling|>`.
    EndSampling,
    /// `<|endoftext|>`.
    EndOfText,
}

impl ChannelTag {
    /// All channel tags.
    pub const ALL: [ChannelTag; 10] = [
        ChannelTag::MessageModel,
        ChannelTag::ContentThinking,
        ChannelTag::ContentText,
        ChannelTag::ContentToolError,
        ChannelTag::ContentInvokeToolJson,
        ChannelTag::ContentInvokeToolText,
        ChannelTag::ContentXml,
        ChannelTag::EndMessage,
        ChannelTag::EndSampling,
        ChannelTag::EndOfText,
    ];

    /// The token's text.
    pub fn text(self) -> &'static str {
        match self {
            ChannelTag::MessageModel => MESSAGE_MODEL,
            ChannelTag::ContentThinking => CONTENT_THINKING,
            ChannelTag::ContentText => CONTENT_TEXT,
            ChannelTag::ContentToolError => CONTENT_TOOL_ERROR,
            ChannelTag::ContentInvokeToolJson => CONTENT_INVOKE_TOOL_JSON,
            ChannelTag::ContentInvokeToolText => CONTENT_INVOKE_TOOL_TEXT,
            ChannelTag::ContentXml => CONTENT_XML,
            ChannelTag::EndMessage => END_MESSAGE,
            ChannelTag::EndSampling => CONTENT_MODEL_END_SAMPLING,
            ChannelTag::EndOfText => ENDOFTEXT,
        }
    }

    /// The token's id.
    pub fn id(self) -> u32 {
        match self {
            ChannelTag::MessageModel => 200_001,
            ChannelTag::ContentThinking => 200_008,
            ChannelTag::ContentText => 200_004,
            ChannelTag::ContentToolError => 200_022,
            ChannelTag::ContentInvokeToolJson => 200_049,
            ChannelTag::ContentInvokeToolText => 200_057,
            ChannelTag::ContentXml => 200_024,
            ChannelTag::EndMessage => 200_010,
            ChannelTag::EndSampling => EOS_ID,
            ChannelTag::EndOfText => PAD_ID,
        }
    }

    /// The tag for a token id, `None` for any other token.
    pub fn from_id(id: u32) -> Option<ChannelTag> {
        ChannelTag::ALL.into_iter().find(|t| t.id() == id)
    }

    /// The tag for a token text, `None` for any other text.
    pub fn from_text(text: &str) -> Option<ChannelTag> {
        ChannelTag::ALL.into_iter().find(|t| t.text() == text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_tags_agree_with_the_known_table() {
        for tag in ChannelTag::ALL {
            assert!(KNOWN.contains(&(tag.text(), tag.id())), "{tag:?}");
            assert_eq!(ChannelTag::from_id(tag.id()), Some(tag));
            assert_eq!(ChannelTag::from_text(tag.text()), Some(tag));
        }
        assert_eq!(ChannelTag::from_id(BOS_ID), None);
    }
}
