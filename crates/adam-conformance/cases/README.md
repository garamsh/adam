# Cases of the core

`core.json` says what a core has to make of messages that keep or break the contracts. `adam-conformance suite core -- <program>` plays each to a core that is started for it alone, so the fake core and the real one are held to the same file.

A core that starts for a case gets a spec with the brain `mind`, the connection `desk` and the route between them. `rule` says what the case is about:

| `rule` | What is sent | `want` |
|---|---|---|
| `spec` | the spec, with `set` put at these places. In `set`, `like` is the number of the plugin whose program it has | `taken`, or `refused` with the field `names` in the reason |
| `host` | a `Say` of the host with so many bytes and attachments | `taken` or `refused` |
| `action` | a `SendAction` of the brain that is right but for the fields named. `{prefix}` is that of the brain's keys | `accepted` or the refusal |
| `say` | the action `say`; `extra` is hexadecimal and added to the arguments | `done` or `invalid` |
| `unit` | a `RegisterUnit` of the connection with one device | `registered` or the refusal |
| `end` | the end of an action the connection got, in an `ActionReport` or, after a restart of the core, in an `OpenAnswer` | `passed on` to the brain, `ends the plugin`, or `uncertain, and ends the plugin` |
| `message` | any `PluginToCore`, after the hello or before it. With `halt`, a message of the halt socket, sent before the hello | `taken`, or `ends the plugin` |

`ends the plugin` means that the core asks the launcher to end it and gives a reason in `PluginState`.
