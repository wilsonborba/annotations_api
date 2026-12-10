# Reviewed language and translation metadata

`training-feedback` v1 is immutable and stays the default. Version2 is opt-in: register its fixture fields, then publish with `make_default=false`. Existing v1 queues retain their exact event IDs, request bodies and schema version.

Version2 adds required `recognition_language` for the reviewed ground-truth text, optional `translation_language`, and optional `translation`. Language tags are bounded BCP47-shaped strings; a translation requires its independent target language. `language` continues to match the authenticated completed recognizer run, and `model_version`, source ownership, original prediction, handwriting samples, stage, deduplication and review gates keep their existing checks. Changing a reviewed language creates a new intent; retrying an unchanged event must reuse its frozen ID/body.

The training export preserves both run-language provenance and the v2 event fields. The approved-feedback consumer in annotations_ai uses `event.recognition_language` for v2 labels and `event.language` for v1 labels; run language remains provenance. Translation is metadata and never replaces the recognition target. Current training preparation supports en/pt-BR/th and explicitly rejects another reviewed language instead of relabeling it as English.

Receipt is `received`, never training approval. The offline consumer accepts only explicitly `approved_for_training` accepted examples, retains original sample columns and prediction/translation provenance, and uses the existing renderer/prepared-snapshot/training reader. Unknown legacy predictions stay unknown and cannot support recognition accuracy claims. This change neither approves samples nor starts training or translation generation.
