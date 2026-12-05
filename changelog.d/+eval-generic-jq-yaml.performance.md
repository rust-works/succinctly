- **The release binary no longer carries jq mode's evaluator over YAML documents** (#8072, #8074).
  The generic evaluator was compiled once per mode and document type, and the copy for jq mode over a YAML document was linked only because a lazy `map` chain and a `group_by` result chose their mode at run time; `succinctly jq` reads no YAML input of its own.
  Each chooses its mode where the mode is known, so that copy is gone but for the conversions `load` and `format_datetime` use, and the stripped x86_64 `cli` build is 4.6% smaller (21,206,696 to 20,223,464 bytes, fat LTO, rustc 1.99.0 at 865c48371).
  No answer changes.
