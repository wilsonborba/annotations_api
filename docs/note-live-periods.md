# Opt-in live report periods

`note-original` version 3 and `note-typed` version 2 add an optional date filter to a live `reports_embed` item/block:

```json
{"kind":"reports_embed","id":"sales","report_id":"sales","project_slug":"work","report_slug":"sales","dataset_id":"daily","mode":"live","source":"link","period_field":"day","period_from":"2026-12-01","period_to":"2026-12-10"}
```

Original items additionally require their normal placement fields. The three period fields form an all-or-none tuple with the project/report/dataset reference. Dates are valid ISO calendar dates with an inclusive ordered range; the field matches `[A-Za-z_][A-Za-z0-9_.-]{0,79}`. The existing Reports endpoint receives `f.day.from` and `f.day.to`; no new Reports resource or collection is introduced. Snapshot cards do not use these fields.

Versions 1 and 2 of Original and version 1 of Typed stay immutable. Publish the new schemas only with `make_default=false`, after compatible readers have been deployed. Ordinary notes and Typed recognition output remain version 1 unless their emitted content requires a newer contract. An existing v3 table retains v3 on editing; saving via an older implicit/v1/v2 writer is rejected with `schema_version_downgrade` rather than removing its filter. Opaque readers may round-trip the same explicit version without interpreting it.

Live cards retain the existing manual refresh and 15-minute cadence. Unrelated note content and placement changes do not reload data. Cache and exported chart-image identities include the period so different filtered views of one dataset remain independent.
