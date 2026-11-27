# Archive property video visits in your own bucket

Start the service, then open a maintenance session:

```sh
export INFRAI_API_KEY="your-key"
export PROPERTY_ARCHIVE_BUCKET="property-session-archive"
cargo run --bin property-session-service
```

In another terminal:

```sh
./scripts/demo.sh
```

The request names maintenance case `MX-1042`, property `cedar-court`, tenant `tenant-28`, the repair summary, and an inspection date. The response contains the RTC room, a tenant room token, a presigned recording `PUT` URL, the private object key, and the reminder text. The recorder sends its WebM bytes directly to that URL.

## The handoff

Infrai supplies the room token and storage URL through a single `INFRAI_API_KEY`. Both calls use the same `https://api.infrai.cc` base URL. The service never gives the server key to a tenant; it returns a scoped room token and a time-limited upload URL instead. No transfer worker sits between the video session and the bucket.

At startup the service creates the named archive bucket as the normal storage setup step. Set `PROPERTY_ARCHIVE_BUCKET` to the private bucket name you control. Each maintenance request receives a deterministic room name and a tenant-scoped key:

```text
properties/cedar-court/tenants/tenant-28/maintenance/MX-1042/inspection.webm
```

The `recording_put_url` accepts an HTTP `PUT` with `Content-Type: video/webm`. Keep tenant documents beside the recording under the same property and tenant prefix. The returned reminder preserves the inspection date at the point the session is created.

With LiveKit or Daily plus S3, this shape would require two signups, two sets of credentials, and a recording export worker written and operated by the application team. Here the room and destination are prepared through one backend interface.

## Check the decision

```sh
cargo test
```

The focused test feeds `MX-1042`, `cedar-court`, `tenant-28`, and inspection date `2026-10-02` into the planner. It expects room `maintenance-MX-1042`, the tenant-scoped recording key above, and reminder `Inspection due 2026-10-02: Check kitchen leak`.

The crate has no Rust package dependencies. It uses `curl` for HTTPS, checks the Infrai response envelope before status handling, maps typed service errors to client statuses, and backs off on rate limiting while honoring `Retry-After`.

## Production notes: Property Session Archive

Above is the happy path. The production checklist: The details below apply to Property Session Archive.

**Account & key**

**Property Session Archive:** Sign in once at the [Infrai console](https://infrai.cc) for a key; the same key and wallet span every capability, from any language over HTTP. Top-ups, autorecharge and usage live in the docs: https://docs.infrai.cc.

**Property Session Archive: Storage**
- **Property Session Archive:** Create the bucket with the right ACL/region up front (`POST /v1/storage/bucket/create`); set CORS for browser uploads (`POST /v1/storage/bucket/set_cors`).
- **Property Session Archive:** Presigned URLs expire — set the shortest workable lifetime. Persistent objects bill by GB·month; set a TTL/lifecycle so unused blobs are reclaimed.
