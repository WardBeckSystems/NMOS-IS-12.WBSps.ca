# NMOS IS-12 · WBSps.ca

The Ward-Beck Audio Tap's AMWA **NMOS IS-12** (Device Control & Monitoring), as a module: its face (`web/`, a tab of the XTM Discovery bay) and its Tap plugin (`rust/`, crate `wbs-is12`), together.

## Transmitters: every Tap module an IS-12 device

- An IS-04 v1.3 node of its own on **:9014** (`WBS_IS12_PORT`, every interface). One IS-04 device per plugged-in Tap module, each with its IS-12 control: `urn:x-nmos:control:ncp/v1.0` at `ws://<host>:9014/x-nmos/ncp/v1.0/<module>`.
- Registered with a registry when one is heard (`_nmos-register._tcp`, heartbeats, fail-over), else advertised peer to peer (`_nmos-node._tcp`).
- The MS-05-02 device model: root block (oid 1), NcDeviceManager (2), NcClassManager (3), then one **WbsApiEndpoint** worker (class `[1, 2, 0, 1]`) per `/api` path of the module. Its properties: `path` (3p1), `methods` (3p2), `value` (3p3, what GET answers, as JSON text), `lastResult` (3p4). Its method: `Post` (3m1, a JSON body to the path).
- Then one object per **parameter** of the module (the Tap's registry, `/api/params`): `WbsBoolParameter` `[1, 2, 0, 2]` (value NcBoolean), `WbsNumberParameter` `[1, 2, 0, 3]` (value NcFloat64, `minimum` 3p5, `maximum` 3p6, `step` 3p7, `unit` 3p8), `WbsStringParameter` `[1, 2, 0, 4]` (value NcString, enum `options` 3p5), `WbsActionParameter` `[1, 2, 0, 5]` (method `Fire` 3m1). Each: `path` 3p1, `label` 3p2, `value` 3p3, `onAir` 3p4; its role is the path with `-` (`faders-3-level`). Set on `value` (or Fire) writes through the module's own POST, only while CONTROL is on; a subscribed parameter notifies when its value changes.
- In the `bcp008` module's device: AMWA **BCP-008** status monitors ([NMOS-BCP-008.WBSps.ca](https://github.com/WardBeckSystems/NMOS-BCP-008.WBSps.ca), the GENERATOR). It holds a block per group (receivers, senders, modules, racks), with an NcReceiverMonitor `[1, 2, 2, 1]`, NcSenderMonitor `[1, 2, 2, 2]` or NcStatusMonitor `[1, 2, 2]` in each, its touchpoint the IS-04 resource it watches.
  - The values are the bcp008 module's. While a controller has the device open, the objects follow its list every second, and each key keeps its oid.
  - `statusReportingDelay` and `autoResetCountersAndMessages` can be Set, and the counter methods and `ResetCountersAndMessages` can be invoked.
  - The classes and datatypes are AMWA's monitoring feature set (`nmos-control-feature-sets/monitoring/models`, bundled with the MS-05-02 ones).
  - AMWA nmos-testing IS-12-01 against `…/ncp/v1.0/bcp008` (2026-12-12, 409 monitors): 119 pass, 0 fail.
- The API catalogue comes from the plugin sources at build time (`build.rs`). A path counts as GET only where a plugin's `get` answers it, so reading a value never acts.
- Commands (batched), subscriptions and property-changed notifications. A subscribed block's value is read once a second, and only while something is subscribed.
- **CONTROL** is off by default. Until it is on, `Post` answers 401 and controllers can only read.
- The class and datatype descriptors are AMWA's own MS-05-02 and monitoring (BCP-008) models (`rust/models/`, Apache 2.0, `LICENSE-AMWA`).
- AMWA nmos-testing IS-12-01 (2026-12-09, v1.0): 106 pass, 0 fail. With invasive MS-05 testing: 109 pass, 0 fail. The rest are optional feature sets this device doesn't use.

## Receivers: an IS-12 controller

- Finds IS-12 controls on NMOS nodes (Bonjour), on query APIs (`_nmos-query._tcp`), on this Tap, and on URLs added by hand (`ws://…` endpoints, `http://…` nodes or registries).
- Opens one, walks it with `GetMemberDescriptors(recurse)`, reads `GetControlClass(includeInherited)` for every class, reads every property, subscribes to every object and keeps the notifications. Sets writable properties and invokes methods.
- Checked against AMWA's `nmos-device-control-mock`: the whole tree and every property read, and a gain set.

## API (on the Tap, `localhost:8467`)

    GET  /api/is12[?open=<ws url>]   {transmit, receive, events}; open = keep that device open (20 s after the last ask)
    POST /api/is12  {"advertise": bool} | {"control": bool} | {"add": url} | {"remove": url}
                    | {"set": {href, oid, id: {level, index}, value}}
                    | {"invoke": {href, oid, methodId, arguments}}

Saved in `is12.json` beside the Tap's log. With `WBS_DRY_RUN=1` it serves but advertises nothing (`WBS_IS12_LIVE=1` advertises anyway).

## Where it is mounted

- Tap: `modules/NMOS-IS-12.WBSps.ca` (`rust/` is a workspace member, `wbs_is12::plug()` in `host/src/main.rs`).
- XTM: `NMOS-IS-12.WBSps.ca/`. `Is12View` mounts in `src/views/discovery-view.ts` (rack page "NMOS IS-12"); `web/is12.css` is imported in `css/xtm.css`.

© 2016 Tony Kuzub. Ward-Beck Systems is a trademark. See LICENSE.
