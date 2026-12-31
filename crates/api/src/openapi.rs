//! The OpenAPI 3.1 document for the M5-10 subset of SPEC §14, served at
//! `GET /api/v1/openapi.json`. Built by hand from one table of routes so the
//! document and the router cannot drift: [`crate::api::ROUTES`] is the
//! single list, and a test checks every route appears here and vice versa.

use serde_json::{Value, json};

use crate::api::{ROUTES, Route};

/// The document, as JSON.
pub fn document() -> Value {
    let mut paths = serde_json::Map::new();
    for r in ROUTES {
        let entry = paths
            .entry(r.path.to_owned())
            .or_insert_with(|| Value::Object(Default::default()));
        if let Value::Object(m) = entry {
            m.insert(r.method.to_ascii_lowercase(), operation(r));
        }
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "noTele control API",
            "version": "1.0.0-m5-10",
            "description": "The control process's HTTP + WebSocket API (docs/SPEC.md §14), first-use subset (card M5-10): load a show, take and out graphics, emergency clean through the video core, NDI source listing and selection, status and alarms. Every mutating request returns the resulting state and its revision and may carry `if_revision` (body or query) for optimistic concurrency; a mismatch is 409 `revision_mismatch`. Mutations are idempotent: repeating one changes nothing and returns `changed: false`.",
        },
        "servers": [{ "url": "/api/v1" }],
        "components": {
            "securitySchemes": {
                "bearer": { "type": "http", "scheme": "bearer", "description": "Required when the control process is configured with api.token_file; the token is the file's first line." }
            },
            "schemas": schemas(),
            "responses": {
                "Error": {
                    "description": "An error: `{ error: { code, message, where? } }`.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } }
                },
                "Mutation": {
                    "description": "The resulting state.",
                    "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Mutation" } } }
                }
            }
        },
        "security": [ {}, { "bearer": [] } ],
        "paths": Value::Object(paths),
        "x-events": {
            "path": "/api/v1/events",
            "description": "WebSocket (RFC 6455) on the same path as GET /events when the request carries Upgrade: websocket. Text frames, one JSON object each, `type` in: `state` (full State on connect and on every change), `gate` (Graphic list, on any gate state change), `alarms` (Alarms, on change), `event` (one Event log line, on each), `metrics` (Health, 1 Hz). The client may send `ping` text frames or WebSocket pings; anything else is ignored.",
        },
    })
}

fn operation(r: &Route) -> Value {
    let mut op = json!({
        "operationId": r.id,
        "summary": r.summary,
        "description": r.description,
        "responses": {
            "200": r.ok_response(),
            "400": { "$ref": "#/components/responses/Error" },
            "401": { "$ref": "#/components/responses/Error" },
            "404": { "$ref": "#/components/responses/Error" },
            "409": { "$ref": "#/components/responses/Error" },
            "503": { "$ref": "#/components/responses/Error" },
        }
    });
    let mut params = Vec::new();
    for name in r.path_params() {
        params.push(json!({
            "name": name,
            "in": "path",
            "required": true,
            "schema": { "type": "string" },
            "description": if name == "id" { "Graphic id (number) or its name from the graphics file." } else if name == "name" { "Show name: the file stem under shows.dir, 1 to 64 of [A-Za-z0-9._-]." } else { "Channel id; 1 in this release." }
        }));
    }
    if r.mutating {
        params.push(json!({
            "name": "if_revision", "in": "query", "required": false,
            "schema": { "type": "integer", "format": "int64" },
            "description": "Apply only if the current revision equals this (also accepted in the JSON body)."
        }));
        op["requestBody"] = json!({
            "required": false,
            "content": { "application/json": { "schema": { "$ref": format!("#/components/schemas/{}", r.body_schema.unwrap_or("MutationRequest")) } } }
        });
    }
    if r.path == "/events" {
        params.push(json!({
            "name": "since", "in": "query", "required": false,
            "schema": { "type": "integer", "format": "int64" },
            "description": "Only events with seq greater than this."
        }));
    }
    if !params.is_empty() {
        op["parameters"] = Value::Array(params);
    }
    op
}

fn schemas() -> Value {
    json!({
        "Error": {
            "type": "object",
            "required": ["error"],
            "properties": { "error": { "type": "object", "required": ["code", "message"], "properties": {
                "code": { "type": "string", "enum": ["bad_request", "unauthorized", "forbidden_origin", "not_found", "method_not_allowed", "revision_mismatch", "no_show", "no_such_graphic", "clean_on", "superseded_by_clean", "gpu_slow", "gpu_settling", "gpu_unread", "rt_incomplete", "rt_starting", "show_refused", "video_core_unavailable", "not_available", "upgrade_required"] },
                "message": { "type": "string" },
                "where": { "type": "string", "description": "file:line:col of a refused show file, when applicable." }
            } } }
        },
        "MutationRequest": {
            "type": "object",
            "properties": { "if_revision": { "type": "integer", "format": "int64" } }
        },
        "SelectSourceRequest": {
            "type": "object",
            "required": ["name"],
            "properties": { "name": { "type": "string", "description": "An NDI source name or address as the video core lists it." }, "if_revision": { "type": "integer", "format": "int64" } }
        },
        "Mutation": {
            "type": "object",
            "required": ["changed", "revision", "state"],
            "properties": {
                "changed": { "type": "boolean" },
                "revision": { "type": "integer", "format": "int64" },
                "state": { "$ref": "#/components/schemas/State" },
                "video_core": { "type": "string", "description": "For clean/normal/source: `ok`, or the error the video core socket gave (the state change is still applied where safe)." }
            }
        },
        "State": {
            "type": "object",
            "required": ["revision", "output", "show", "graphics", "channel", "alarms"],
            "properties": {
                "revision": { "type": "integer", "format": "int64", "description": "Scene revision; changes on load, take, out, clean, normal." },
                "uptime_ms": { "type": "integer", "format": "int64" },
                "output": { "$ref": "#/components/schemas/Output" },
                "show": { "oneOf": [ { "$ref": "#/components/schemas/Show" }, { "type": "null" } ] },
                "graphics": { "type": "array", "items": { "$ref": "#/components/schemas/Graphic" } },
                "channel": { "$ref": "#/components/schemas/Channel" },
                "alarms": { "$ref": "#/components/schemas/Alarms" }
            }
        },
        "Output": {
            "type": "object",
            "properties": {
                "mode": { "type": "string", "enum": ["normal", "clean"] },
                "mix_enabled": { "type": ["boolean", "null"], "description": "What the video core last reported." },
                "latency_frames": { "type": ["integer", "null"] },
                "revision": { "type": "integer", "format": "int64" }
            }
        },
        "Show": {
            "type": "object",
            "properties": {
                "name": { "type": "string" }, "path": { "type": "string" },
                "sport": { "type": "string" }, "sport_name": { "type": "string" },
                "preset": { "type": ["string", "null"] },
                "wrong_limit_m": { "type": "number" },
                "graphics": { "type": "integer" },
                "images": { "type": "array", "items": { "type": "object", "properties": {
                    "id": { "type": "integer" }, "path": { "type": "string" }, "sha256": { "type": "string" },
                    "width": { "type": "integer" }, "height": { "type": "integer" } } } }
            }
        },
        "ShowList": {
            "type": "object",
            "properties": {
                "dir": { "type": ["string", "null"] },
                "current": { "type": ["string", "null"] },
                "shows": { "type": "array", "items": { "type": "object", "properties": {
                    "name": { "type": "string" }, "path": { "type": "string" }, "valid": { "type": "boolean" }, "problems": { "type": "array", "items": { "type": "string" } } } } }
            }
        },
        "Graphic": {
            "type": "object",
            "properties": {
                "id": { "type": "integer" }, "name": { "type": "string" }, "source": { "type": "string" },
                "plane": { "type": "string", "enum": ["under_foreground", "over_all"] },
                "shape": { "type": "string", "enum": ["stripe", "area", "arc"] },
                "take_fade_frames": { "type": "integer" },
                "taken": { "type": "boolean", "description": "The operator has taken it." },
                "on_air": { "type": "boolean", "description": "Taken, output normal and the render's gate is on or fading." },
                "tally": { "type": "string", "enum": ["out", "on_air", "held", "clean"], "description": "Companion feedback word: grey OUT, red ON AIR, amber HELD (taken but the gate keeps it off), CLEAN." },
                "gate": { "$ref": "#/components/schemas/Gate" }
            }
        },
        "Gate": {
            "type": "object",
            "properties": {
                "state": { "type": "string", "enum": ["unknown", "off", "fading_in", "on", "fading_out", "cut"] },
                "detail": { "type": ["object", "null"], "description": "good_frames for off, step for fades, reason for cut (error_too_large, identity_uncertain, verifier_failed, prediction_too_long, no_pose, input_lost, emergency)." },
                "word": { "type": "string", "description": "Operator wording (docs/design/UI.md §11)." },
                "confidence": { "type": ["object", "null"], "properties": { "frame": { "type": "integer" }, "e95_m": { "type": "number" }, "identity_p": { "type": "number" }, "verifier": { "type": ["number", "null"] } } }
            }
        },
        "Channel": {
            "type": "object",
            "properties": {
                "id": { "type": "integer" },
                "video_core": { "type": "object", "properties": {
                    "connected": { "type": "boolean" }, "run": { "type": ["integer", "null"] }, "state": { "type": ["integer", "null"] },
                    "latency_frames": { "type": ["integer", "null"] }, "mix_enabled": { "type": ["boolean", "null"] },
                    "input": { "type": ["string", "null"], "enum": ["valid", "no_signal", "wrong_format", null] },
                    "last_frame_plus_1": { "type": ["integer", "null"] },
                    "counters": { "type": ["array", "null"], "items": { "type": "integer" } },
                    "age_ms": { "type": ["integer", "null"] }, "last_error": { "type": ["string", "null"] } } },
                "render": { "type": "object", "properties": {
                    "connected": { "type": "boolean" }, "scene_revision": { "type": ["integer", "null"] },
                    "frame": { "type": ["integer", "null"] }, "age_ms": { "type": ["integer", "null"] },
                    "frames": { "type": ["object", "null"], "description": "The render's frame counters since it started (RENDER_HEALTH).", "properties": {
                        "taken": { "type": "integer" }, "not_taken": { "type": "integer", "description": "Frames captured while the render was busy: out without graphics." },
                        "committed": { "type": "integer", "description": "Taken frames whose layer was published by its deadline: the only frames out with graphics." },
                        "late": { "type": "integer" },
                        "degraded": { "type": "integer", "description": "Taken frames sent out clean because the render was degraded (graphics off)." },
                        "degraded_entries": { "type": "integer" } } },
                    "missed_pct": { "type": ["number", "null"], "description": "Frames that went out without the render's layer (so without graphics: not taken, late, degraded or failed) as a percentage of all frames captured over the last missed_window_s; null until 2 s of reports. The render_degraded alarm is raised at 5 %." },
                    "missed_window_s": { "type": "integer" } } },
                "gpu": { "oneOf": [ { "type": "null", "description": "No GPU watch configured ([gpu] in the control config)." }, { "type": "object", "properties": {
                    "min_mem_clock_mhz": { "type": "integer", "description": "The host's threshold ([gpu] min_mem_clock_mhz)." },
                    "refuse_take": { "type": "boolean" },
                    "settle_ms": { "type": "integer", "description": "How long the clock must hold at or above the threshold, with the render connected, before TAKE ([gpu] settle_ms)." },
                    "slow": { "type": "boolean", "description": "Two readings in a row below the threshold: alarm gpu_slow, and TAKE refused with 409 gpu_slow when refuse_take." },
                    "held_ms": { "type": ["integer", "null"], "description": "How long the current unbroken run of readings at or above the threshold has lasted since the render connected; null when there is none." },
                    "take_ready": { "type": "boolean", "description": "The watch allows TAKE now." },
                    "take_block": { "type": ["string", "null"], "enum": ["gpu_slow", "gpu_settling", "gpu_unread", null], "description": "The 409 code TAKE would get from the watch now; null when it allows TAKE." },
                    "mem_clock_mhz": { "type": ["integer", "null"] }, "max_mem_clock_mhz": { "type": ["integer", "null"] },
                    "gr_clock_mhz": { "type": ["integer", "null"] }, "pstate": { "type": ["string", "null"] },
                    "power_w": { "type": ["number", "null"] }, "util_pct": { "type": ["integer", "null"] },
                    "age_ms": { "type": ["integer", "null"] }, "last_error": { "type": ["string", "null"] } } } ] },
                "rt": { "type": "object", "description": "Real-time protection of the video core and the render (D-075): their RT monitor reports (the core's RT_STATUS, asked every 1 s; the render's RENDER_RT). A report not received is null (unknown: an older peer, a render not connected) and gates nothing.", "properties": {
                    "state": { "type": "string", "enum": ["unknown", "off", "starting", "complete", "incomplete"], "description": "incomplete if either report is, else starting if either is, else unknown if one is missing, else complete if either asked for anything, else off." },
                    "required": { "type": "boolean", "description": "Either report is required ([rt] require, --rt-require): the go-live posture." },
                    "take_block": { "type": ["string", "null"], "enum": ["rt_incomplete", "rt_starting", null], "description": "The 409 code TAKE would get now: a required report incomplete (every taken graphic is also taken out) or starting; null when TAKE is allowed." },
                    "took_out_at": { "type": ["integer", "null"], "format": "int64", "description": "When a required report's incompleteness last took every graphic out (control's clock, as an event's at_ms), while the amber alarm rt_took_out is latched: nothing goes back on air by itself when the protection returns. Cleared by the next accepted TAKE, OUT, CLEAN, NORMAL or show load (D-079); null otherwise." },
                    "core": { "oneOf": [ { "type": "null" }, { "$ref": "#/components/schemas/RtReport" } ] },
                    "render": { "oneOf": [ { "type": "null" }, { "$ref": "#/components/schemas/RtReport" } ] } } },
                "thresholds": { "type": "object", "description": "GateThresholds in force (SPEC §8.4)." },
                "graphics": { "type": "array", "items": { "$ref": "#/components/schemas/Graphic" } }
            }
        },
        "RtReport": {
            "type": "object",
            "description": "One process's RT monitor report (D-075). Never complete while a requested thread lacks its grant.",
            "properties": {
                "policy": { "type": "string", "enum": ["none", "fifo", "rtkit"] },
                "required": { "type": "boolean" },
                "state": { "type": "string", "enum": ["off", "starting", "complete", "incomplete"] },
                "threads": { "type": "array", "maxItems": 32, "items": { "type": "object", "properties": {
                    "name": { "type": "string" },
                    "tid": { "type": "integer", "description": "0 = not found (not registered, not seen)." },
                    "want": { "type": "integer", "description": "The wanted priority; 0 = a pin or memory lock only." },
                    "outcome": { "type": "string", "enum": ["granted", "refused", "missing", "lost", "exited", "pending", "unverified"], "description": "unverified: the grant could not be checked (a failed /proc read); counts as lacking it." },
                    "detail": { "type": "string", "maxLength": 200 } } } },
                "xcpu": { "type": "integer", "description": "SIGXCPU signals in the process (a real-time thread ran 100 ms without blocking)." },
                "transitions": { "type": "integer", "description": "Changes of state since the process's monitor started." }
            }
        },
        "Sources": {
            "type": "object",
            "properties": {
                "available": { "type": "boolean", "description": "False when the video core has no NDI input (it answered NOT_AVAILABLE) or is unreachable." },
                "message": { "type": ["string", "null"] },
                "sources": { "type": "array", "items": { "type": "string" } }
            }
        },
        "Alarms": {
            "type": "object",
            "properties": {
                "count": { "type": "integer" }, "unseen": { "type": "integer" },
                "alarms": { "type": "array", "items": { "type": "object", "properties": {
                    "code": { "type": "string", "enum": ["clean_on", "vcore_unreachable", "vcore_stale", "input_no_signal", "input_wrong_format", "mix_disabled", "no_show", "render_unreachable", "render_stale", "scene_not_applied", "graphic_held", "image_refused", "render_degraded", "gpu_slow", "gpu_unread", "rt_incomplete", "rt_took_out", "state_not_restored", "state_not_saved"] },
                    "severity": { "type": "string", "enum": ["red", "amber"] },
                    "message": { "type": "string" }, "seen": { "type": "boolean" } } } }
            }
        },
        "Health": health_schema(),
        "Event": {
            "type": "object",
            "properties": { "seq": { "type": "integer", "format": "int64" }, "at_ms": { "type": "integer", "format": "int64" }, "kind": { "type": "string" }, "message": { "type": "string" } }
        },
        "EventList": { "type": "array", "items": { "$ref": "#/components/schemas/Event" } },
        "Metrics": { "type": "string", "description": "Prometheus text exposition." },
        "Channels": { "type": "array", "items": { "$ref": "#/components/schemas/Channel" } },
        "Document": { "type": "object", "description": "This document." }
    })
}

/// `GET /health` (its own `json!`: one object with every schema exceeds
/// the macro's recursion limit).
fn health_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "status": { "type": "string", "enum": ["ok", "alarm"] },
            "revision": { "type": "integer", "format": "int64" }, "uptime_ms": { "type": "integer", "format": "int64" },
            "output": { "type": "string", "enum": ["normal", "clean"] }, "show": { "type": ["string", "null"] },
            "taken": { "type": "integer" }, "video_core_connected": { "type": "boolean" }, "render_connected": { "type": "boolean" },
            "alarms": { "type": "integer" }, "alarms_red": { "type": "integer" }, "alarms_unseen": { "type": "integer" },
            "render_missed_pct": { "type": ["number", "null"], "description": "As channel.render.missed_pct." },
            "gpu_mem_clock_mhz": { "type": ["integer", "null"], "description": "Last GPU memory clock reading; null without a GPU watch." },
            "gpu_slow": { "type": "boolean", "description": "The GPU watch measures the memory clock below the host threshold (alarm gpu_slow)." },
            "gpu_take_block": { "type": ["string", "null"], "enum": ["gpu_slow", "gpu_settling", "gpu_unread", null], "description": "As channel.gpu.take_block: why TAKE would be refused by the GPU watch now; null when it would not." },
            "rt_state": { "type": "string", "enum": ["unknown", "off", "starting", "complete", "incomplete"], "description": "As channel.rt.state." },
            "rt_required": { "type": "boolean", "description": "As channel.rt.required." },
            "rt_take_block": { "type": ["string", "null"], "enum": ["rt_incomplete", "rt_starting", null], "description": "As channel.rt.take_block." },
            "rt_took_out_at": { "type": ["integer", "null"], "format": "int64", "description": "As channel.rt.took_out_at: when an RT fault last took every graphic out (control's clock, as an event's at_ms), while the amber alarm rt_took_out is latched; null otherwise. Nothing goes back on air by itself; the next accepted TAKE, OUT, CLEAN, NORMAL or show load clears it (D-079)." },
            "rt_core": { "type": ["string", "null"], "enum": ["off", "starting", "complete", "incomplete", null], "description": "As channel.rt.core.state; null = no report (unknown)." },
            "rt_core_required": { "type": ["boolean", "null"], "description": "As channel.rt.core.required; null = no report." },
            "rt_render": { "type": ["string", "null"], "enum": ["off", "starting", "complete", "incomplete", null], "description": "As channel.rt.render.state; null = no report (unknown)." },
            "rt_render_required": { "type": ["boolean", "null"], "description": "As channel.rt.render.required; null = no report." }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_route_is_documented_once_and_refs_resolve() {
        let doc = document();
        let paths = doc["paths"].as_object().unwrap();
        let mut n = 0;
        for r in ROUTES {
            let ops = paths
                .get(r.path)
                .unwrap_or_else(|| panic!("{} missing", r.path));
            let op = ops
                .get(r.method.to_ascii_lowercase())
                .unwrap_or_else(|| panic!("{} {} missing", r.method, r.path));
            assert_eq!(op["operationId"], r.id);
            n += 1;
        }
        let documented: usize = paths.values().map(|v| v.as_object().unwrap().len()).sum();
        assert_eq!(documented, n);
        // Every $ref points at a component that exists.
        let schemas = doc["components"]["schemas"].as_object().unwrap();
        let responses = doc["components"]["responses"].as_object().unwrap();
        let text = doc.to_string();
        for piece in text.split("\"$ref\":\"").skip(1) {
            let target = piece.split('"').next().unwrap();
            let name = target.rsplit('/').next().unwrap();
            let ok = if target.contains("/schemas/") {
                schemas.contains_key(name)
            } else {
                responses.contains_key(name)
            };
            assert!(ok, "unresolved {target}");
        }
        assert_eq!(doc["openapi"], "3.1.0");
    }
}
