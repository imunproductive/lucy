//! Plug links, node actions, variable stores and state begin.
//!
//! Client research (1.74): a plug walk (0x7FF78AA83FA0) follows the links in
//! order. A state target only gets a begin (or abort) request, an event at
//! now, so a state never begins inside a walk; actions and conditions run at
//! once. The server runs every node that is not client-only. A link enters a
//! state through the base plug enter (0x7FF78AA83D80): the abort plug asks
//! for an abort, others a begin. DoBeginState (0x7FF78AA80790): exclusive
//! states end, OnBegin, OnEnter, m_onBeginPlug, m_subgraphPlug, then the
//! completion check (TryComplete 0x7FF78AA81570; base IsComplete
//! 0x7FF78AA83EC0: the first transition plug that takes a link; the state then
//! queues its own abort at now). DoAbortState 0x7FF78AA80480 / DoFinishState
//! 0x7FF78AA80B10: queued events dropped, the subgraph's states (the plug's
//! m_FF3DAF1E list) aborted (0x7FF78AA7FD00), the class's own end, then
//! m_onAbortPlug / m_onFinishedPlug and m_onEndPlug. A state's button edge is
//! vt+0x128 and its output to a linked variable vt+0x188. SetVar
//! (0x7FF78AA7D300): the value (failure: int 0), then a keyed insert, an
//! element write or a plain assignment with the value's own type; then
//! m_outPlug. SetVar and SetVars read their values as assignments (+28, a
//! config list collects into an array: `expr::evaluate_value`). ActiveQuery:
//! a link into its m_inPlug (an STU_A1AAB8C4 input plug) does not begin it;
//! it follows m_7273C81B when the state is on and
//! m_C6F3744E when off (vt+0x198 0x7FF78AAA8920, called by the plug enter for
//! every input plug that is not the abort plug). 01CF st70 is one: on while
//! 01CF waits for 0A43.025, it pulses st108 (the kill feed line) when 003E.025
//! comes.

use super::*;

/// Actions that change nothing the server tracks: the client runs the same
/// graphs and plays effects, records stats and shows its own messages itself.
/// The server only follows their out plug. The list is the Python reference's
/// (`no_op` in `ow174/game/script/nodes.py`) and one from upstream's research.
const SERVER_NO_OPS: &[&str] = &[
    "STUStatescriptActionEffect",
    "STU_100EF8C2", // SendClientOnlyGameMessage
    "STUStatescriptActionSendClientGlobalGameMessage",
    "STUStatescriptActionPlayScript",
    "STU_7106C356", // unnamed, listed by the Python reference
    "STU_C43F9944", // unnamed, listed by the Python reference
    // Records optional trace data, then follows m_outPlug (client function
    // 1B6EBA0; leafall903/ORPHEUS (MIT), commit c239a84, nodes.py). Melee,
    // graph 0043 node 44.
    "STU_6E5C5F66",
    // The base Action: the PC factory builds no class of its own and the
    // inherited handler (1B6EBA0) only records a prediction entry, then
    // follows the empty out plug (leafall903/ORPHEUS (MIT),
    // `wheel_base_action` in nodes.py, `docs/COMMUNICATION_WHEEL.txt`).
    // 05AD node 165 and 023A/02CF/0686's server-only unlock-use reports.
    // `STU_71FE9852` too, the wheel's terminal action after each
    // PlayScript (05AD nodes 154 and 155, 02CF node 32: an entity
    // `m_06B5A4F1` and an enum `m_E6525980`): no registration of its own,
    // the base Action's run 0x7FF78AA7EBA0 and execute 0x7FF789C44A80
    // (`python tools/stu.py STU_71FE9852`; leafall903/ORPHEUS (MIT)
    // `f906823c`).
    "STU_631D36C3",
    "STU_71FE9852",
    "STU_94771561",
    // Execute 0x7FF789C3B040: the statescript's frame (+1 when its enum
    // m_93CDFD2F is 1) as seconds (0x7FF789AC7100) raises a time on the
    // entity's component 28 (+0x3A8) and its component 24 (+0x2B0)
    // (0x7FF789B778D0); neither component is networked (no mirror), so the
    // wire never carries it. Ability graphs of
    // Cassidy, Doomfist, Genji, Pharah, Reinhardt, Tracer (16 nodes).
    "STU_6FEE499E",
    // Its own run (0x7FF7898195A0) jumps straight to the base run: the
    // string m_5328E4F8 and value m_07DD813E are never read (69 nodes, the
    // death layer `01CB` rid54/rid55 among them).
    "STU_9F3FE778",
    // A voice category action (`Action_STU_3D419B63` 0x7FF789BC9C70): for
    // each `m_targets` entity it calls the client's voice system (the one
    // `VoiceStimulus` plays through) at vtable +128 with `m_category`, a
    // `079` voice category, or none. Assumption: it stops the target's
    // lines of that category (sound only; `069A` rid7/rid8 run it with
    // category `0005` as an emote begins and ends, `03F2` rid32 for the
    // announcer, `1BEE` rid12). All four uses are networked with a remote
    // index; the server has no voice playing, and the clients run them
    // from the frames' remote messages (`vm/play.rs` `record_frame_action`).
    "STU_3D419B63",
    // The Workshop Inspector's server-only nodes (no client registration):
    // Enable/Disable Inspector Recording `2425`/`2426` (`STU_B80EB51C`, its
    // bool `m_9A9E72EC`) and Log To Inspector `2E80` (`STU_61975068`). The
    // retail server recorded for the Inspector; Lucy keeps no Inspector
    // (`docs/dev/loose-ends.md`), so they only go on.
    "STU_B80EB51C",
    "STU_61975068",
    // `0F4A` rid71 at the match's end: the match's record (its round count
    // `m_1AF7DD3E`, the map's objective name, the attackers, each team's
    // progress, time bank and score, the winner `m_9870F4ED` = #7525) for
    // a server-only action (no registration of its own: the base action's
    // run, `python tools/stu.py STU_86A2C83C`). Likewise `STU_88DE7AD3`,
    // the winner `m_F97A13C6` = #7525 alone as each mode graph's match
    // end begins (`0F4A` rid57, `0D0B`, `0D76`, `0EC2`, `0F60`; no
    // registration of its own, `python tools/stu.py STU_88DE7AD3`). The
    // server keeps the match's result itself from #7525
    // (`lucy_sim::match_flow` `MatchFlow::follow`) for the lobby.
    "STU_86A2C83C",
    "STU_88DE7AD3",
    // A SendGameMessage of its own (`Action_STU_1470EF32` 0x7FF7898164B0,
    // parent `STU_473D3BBD`): `180A` rid39 and `0281`/`0282`/`0EC2` send
    // `07F1` with it, which only client-only entries take (`0D57` rid141,
    // `1A52` rid99). Nothing on the server takes it.
    "STU_1470EF32",
    // The capture points' `0E8E` match stats and calls, server-only with
    // no registration of their own (the base action's run, `python
    // tools/stu.py STU_1F2DB0E9`, `STU_3A276B3A`): `STU_1F2DB0E9` adds
    // `m_amount` to the `m_targets`' stat `m_B44A42A0` (an `E7FEC166`
    // enum: 18 on the capturers as the point falls, rid65), and
    // `STU_3A276B3A` sends a message with no target field (`0680`,
    // `113A`, `0114` as the point is taken, rid165/rid166/rid169). The
    // server keeps no `E7FEC166` stats and whom the message goes to is
    // not in the data (docs/dev/loose-ends.md).
    "STU_1F2DB0E9",
    "STU_3A276B3A",
    // A text the client shows (`Action_STU_D6EB7F8D` 0x7FF7899E24E0, its
    // own execute of the display texts `m_B14A97B7`/`m_7E04D264`; `0E8E`
    // rid125, remote 19, formats the point's letter `#1753` and owner
    // `#99e` into `730B.07C` as the point falls). The client runs it from
    // the frames' remote action pulses, as `STUStatescriptActionEffect`;
    // nothing on the server.
    "STU_D6EB7F8D",
    // Server-only actions of the match with no registration of their own
    // (the base action's run and `execute` 0x7FF789C44A80, `mov al, 1`;
    // `python tools/stu.py`): `STU_43B63AD0` (an identifier
    // `m_9ACAD20A`, a text `m_980D78D3` and `m_targets`; `0E8E` rid70 as
    // a point falls, `0F4A` rid107/rid109/rid244), `STU_E160831C` (an
    // enum `m_5ED79353`, `0F4A` rid241) and `STU_F9F42280` (two bools
    // and an int: the round's or match's result report, `0EC2` rid225
    // with the round's winner #7759, `0C35` rid14/rid106 with the match's
    // winner #7525 and #7858; no client code reads its three fields,
    // refs/reports/ModeGraphGaps.md, "Result report"). The client runs
    // the base action; what the retail server kept of them is not in the
    // data. The graphs decide scores and winners themselves.
    "STU_43B63AD0",
    "STU_E160831C",
    "STU_F9F42280",
    // `0F4A` rid473 (remote 89), while the current objective is a
    // checkpoint (`#20257` the payload, rid474): `Action_STU_B49F8723`
    // 0x7FF7897F3340 takes the world's movement system (component 28's
    // slot of `world+0x140`) and passes it each entity with component 52
    // (`sub_7FF789B0D760` → `sub_7FF789AEDCD0`): the client's own mover
    // bookkeeping, which the server's mover has no counterpart of
    // [inference: nothing the server tracks].
    "STU_B49F8723",
];

/// Unnamed actions the server runs as no-ops without knowing what they do,
/// as the Python reference did for every node it had no model for. Each use is
/// recorded as an [`Assumption`].
const ASSUMED_NO_OPS: &[&str] = &[
    "STU_E9694EFD", // Soldier: 76's sprint, graph 0255 node 40; hashed fields only
    // Server-only (no registration of its own: the base action's run):
    // m_D7DDEEAD points for m_target (always the owner), m_instigator
    // optional. 23 sites: 120 or 60 on an ability's use, 40 a second
    // during an ultimate, Genji's deflect (03A3) and Sigma's grasp (1D02)
    // the damage they took from #41 beside its ult charge. Likely the On
    // Fire score, a server rule the server has no model of.
    "STU_D087B558",
    // Play of the Game data: server-only (no registration of its own: the
    // base action's run, `tools/stu.py`), one inline `PlayOfTheGameData`
    // (a `0C2` category, m_id, m_value, m_targets, m_description) and no
    // output variable. 28 nodes in 10 graphs; the body's `01D8` (under
    // `004B`) scores the owner's kills, heals and saves with it, and its
    // st3 waits for the mode's `0694`, which `13C0` holds in the Practice
    // Range. The server plays no Play of the Game, so it keeps no score.
    "STU_0FC6DAEA",
    // The death layer `01CB`'s kill cam (rid38 st21's path, only with a
    // respawn time): server-only actions (no registration of their own).
    // Strong guess from their fields and place: STU_3218BAEB records a reel
    // of m_8796592F (#2441) seconds of m_0FD68554's view into m_D1F6024E
    // (#1374, -1 before); STU_5EAA04BB plays script m_script (#9694) with
    // message 0673 and that reel. The server records no reel: #1374 stays
    // -1, which the camera state STU_D75CDECC then reads.
    "STU_3218BAEB",
    "STU_5EAA04BB",
    // Mode actions with no registration of their own (the base action's
    // run 0x7FF78AA7EBA0: the client follows m_outPlug; leafall903/ORPHEUS
    // (MIT) `rust` `vm/nodes.rs`, the 104319 class registry, checked with
    // `tools/stu.py`). Server-only meaning unknown: STU_7947FBE4 (no
    // fields; 181D), STU_5B025A5D and STU_8A8255AF (an integer
    // m_5FAC4660, the latter a float m_5CF63914; 0D94). STU_147B34C6 ends
    // the game (`vm/actions.rs`).
    "STU_7947FBE4",
    "STU_5B025A5D",
    "STU_8A8255AF",
    // Server-only (no registration of its own): three numbers
    // (`m_2B82763B`, `m_22248C37`, `m_5C22817C`) for `m_targets`, always
    // itself. On the deployables, the RIP-Tire and D.Va's mech, mostly from
    // their entry; the first two grow with Torbjörn's turret's level
    // (`1688` rid70/rid72/rid73: 0.25/0.4, 0.5/0.6, 1/1). Meaning unknown.
    "STU_A90C5991",
];

/// Melee's states (graph 0043): knockback and three unnamed ones. The client
/// reads them as on/off only ("none" codec); the server doesn't run their
/// effect yet, like the Python VM.
const ASSUMED_INERT_STATES: &[&str] = &[
    // Both Teleporter ends' test for solid geometry in the actor's body
    // (`157D` rid52, `158E` rid53): server-only (no registration of its
    // own), and it never fires here. docs/dev/loose-ends.md, "Deployables
    // aren't crushed by moving geometry".
    "STU_57BDCAB6",
    "STU_23A00A53",
    "STU_0A6BE10E",
    "STUStatescriptStatePhysicsExplosion",
    "STU_B5C87F3D",
];

/// The player controller's native states (`0C90`): their client codec has
/// no payload (reader 0x7ff78abf5640), and what they do on the server is
/// unknown, so they run as plain states with an assumption. ForProbe
/// (`0C90` st75/st76, server-only: values for native game code), Reloader
/// (`0C90` st106: on a native event it stores the possessed body's place
/// and heading for StateHero and sends `0687` to itself; it never fires
/// here) and StateHero (`0C90` st0, `13C1` st41: the controller's hero
/// body at `0687`'s spawn point after a hero change; a generic state on the
/// client, `RespawnFacing.md`; the server makes and possesses the body
/// itself). HeroSelect runs (`vm/hero_select.rs`).
///
/// The mode's `0CBB` has two more with no registration of their own (the
/// base state: the client does nothing with them), so server-only: `STU_7F488C3E`
/// (st46-st49, no fields, under the phase stacks #19528e setup, #12113e
/// round, #19527e round end, #19526e match end) and `STU_54BBC96C` (st35,
/// no fields, 12 s after a round's end while #8078e is false). What the
/// retail server did with them is not known.
///
/// Meteor Strike's (`0C51`, Doomfist.md §24): `STU_3BC72DE1` (st26, the
/// view: its begin and end `0x7FF7898267C0` set component 43's camera
/// configs) and `STU_582E0D5F` (st20, a runtime of its own, slots 17 and
/// 36, 25 view fields) are the client's to run from their remote states
/// (its `STU_D07EBF01` st76/st78 is the Workshop's Invincible, which the
/// server runs: `vm/statuses.rs`).
/// And the Workshop chase helpers' `STU_F89A564A` (Chase Player / Global
/// Variable At Rate's `1CCF`/`1CD0` st2: `m_entity` the owner,
/// `m_B3867877` the chased variable's index; the base state on the
/// client, a codec of none), whose subgraph st3 (`STU_1B2CD7F2`, the
/// event context) the clients get: a mark for the retail rule engine that
/// the variable moves [inference]; Lucy's engine reads the variables
/// each tick anyway.
///
/// D.Va's `026A` has three more with no registration of their own:
/// `STU_A6F5A33A` (st29, no fields, round the message `08A5` the pilot
/// holds to herself while she is stowed), `STU_E9485CAF` (st37: an
/// identifier on its targets, `191E` on her controller in the mech, and in
/// five more graphs on the owner) and `STU_45D3C742` (st65, and
/// Duplicate's `19EB` st88: health tag lists, `074E` in the second, for the
/// source #38 on the owner while that one is stowed and Invincible).
const ASSUMED_PLAIN_STATES: &[&str] = &[
    "STU_0C3A5D53",
    "STU_AB09B113",
    "STUStatescriptStateHero",
    "STU_7F488C3E",
    "STU_54BBC96C",
    "STU_3BC72DE1",
    "STU_582E0D5F",
    "STU_F89A564A",
    "STU_A6F5A33A",
    "STU_E9485CAF",
    "STU_45D3C742",
];

impl<'graph, 'world, 'machine, W: World + ?Sized> Vm<'graph, 'world, 'machine, W> {
    pub(super) fn follow(
        &mut self,
        id: u16,
        node: &Node,
        path: &str,
        caller: Option<StateKey>,
        depth: usize,
    ) -> Result<bool, InitFault> {
        if depth >= MAX_PLUG_DEPTH {
            return Err(InitFault::PlugDepth);
        }
        self.spend("plug traversal")?;
        let mut taken = false;
        let graph = self.graph(id);
        for (position, input) in node.links(path) {
            self.spend("plug target")?;
            let Some(position) = position else {
                // The reference treats an unresolved plug as taken.
                taken = true;
                continue;
            };
            let Some(target) = graph.node(position) else {
                self.report(self.site(id, node), Issue::MissingNode(position));
                taken = true;
                continue;
            };
            if target.client_only {
                continue;
            }
            if target.is_state() {
                if let Some(raw) = target.state {
                    let key = StateKey { instance: id, raw };
                    if target.class == "STU_01178155" && input == "m_inPlug" {
                        let state = self.machine.snapshot.instances[&id]
                            .states
                            .entry(raw)
                            .or_insert_with(|| State::dormant(StateKind::ActiveQuery));
                        let output = if state.active {
                            "m_7273C81B"
                        } else {
                            "m_C6F3744E"
                        };
                        self.follow(id, target, output, Some(key), depth + 1)?;
                        taken = true;
                        continue;
                    }
                    if target.class == "STU_5E805B5A" && input == "m_F4DD996D" {
                        // The spawn picker consumes its input, and picks
                        // only while active (`vm/entities.rs`).
                        if self.state(key).is_some_and(|state| state.active) {
                            self.pick_spawn(key, target, depth + 1)?;
                        }
                        taken = true;
                        continue;
                    }
                    if target.class == "STU_7B9E8909" && input == "m_inPlug" {
                        // The bridge consumes its input even when inactive. Only an
                        // explicit begin request can open it.
                        let state = self.machine.snapshot.instances[&id]
                            .states
                            .entry(raw)
                            .or_insert_with(|| State::dormant(StateKind::Plain));
                        if state.active {
                            self.follow(id, target, "m_outPlug", Some(key), depth + 1)?;
                        }
                        taken = true;
                        continue;
                    }
                    if target.class == "STUStatescriptStateAbility" && input == "m_3B7BED2E" {
                        self.stop_ability(key, target, depth + 1)?;
                        taken = true;
                        continue;
                    }
                    if target.class == "STUStatescriptStateBlinkEffect" && input == "m_C2440186" {
                        taken = self.blink_input(key, target) || taken;
                        continue;
                    }
                    if target.class == "STU_43DB06B1" && input == "m_6647ED22" {
                        self.confirm_placement(key, target, depth + 1)?;
                        taken = true;
                        continue;
                    }
                    if target.class == "STU_4C96470A"
                        && !landing::is_landing(target)
                        && input == "m_6647ED22"
                    {
                        self.confirm_placement_prompt(key, target, depth + 1)?;
                        taken = true;
                        continue;
                    }
                    if matches!(target.class.as_str(), "STU_6C7C71D8" | "STU_41484EE1")
                        && input == "m_C721B06C"
                    {
                        self.input_placement_probe(key, target, depth + 1)?;
                        taken = true;
                        continue;
                    }
                    if target.class == "STU_ECAEE401" && input == "m_8CBFEBB9" {
                        // The AI movement state's request input (an
                        // `STU_A1AAB8C4`, client slot 51 `0x7FF789B8A1A0`
                        // hands it to the AI movement component 88): it
                        // reads its move goal again, only while active.
                        if self.state(key).is_some_and(|state| state.active) {
                            self.resolve_ai_move(key, target);
                        }
                        taken = true;
                        continue;
                    }
                    let event = if input == ABORT_PLUG {
                        Event::Abort(raw)
                    } else {
                        Event::Begin(raw)
                    };
                    self.post(id, event)?;
                    taken = true;
                }
            } else if target.class == "STU_1113EBD5" {
                // A join knows which plug brought each input
                // (`Instance._follow` keeps `plug_source` in upstream's runtime.py).
                taken = self.join(id, target, node.pos, path, caller, depth + 1)? || taken;
            } else {
                let caller = if target.is_action() { None } else { caller };
                taken = self.run_node(id, target, caller, depth + 1)? || taken;
            }
        }
        Ok(taken)
    }

    pub(super) fn run_node(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
        depth: usize,
    ) -> Result<bool, InitFault> {
        self.spend("node execution")?;
        self.record_frame_action(id, node);
        match node.class.as_str() {
            _ if is_entry(node) => self.follow(id, node, "m_outPlug", None, depth),
            "STUStatescriptActionSetVar" => {
                if !self.store(id, node, &node.fields, true)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            // `STU_57692020` sends without `m_targets` (`0686` rid19 sends
            // `0307` after Need Healing): the engine picks the receivers
            // (`send_game_message`).
            "STUStatescriptActionSendGameMessage" | "STU_57692020" => {
                if !self.send_game_message(id, node)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STUStatescriptActionPlayScript" => {
                self.play_script(id, node)?;
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            // A PlayScript start entry: [`Self::play_script`] binds its
            // parameters before it runs.
            "STU_BB4AC733" => self.follow(id, node, "m_outPlug", None, depth),
            // The emote's end (069A nodes 7 and 8, category 5): retire the
            // 1040 helper, then follow the out plug (upstream
            // `finish_wheel_emote`; CB9C70 passes target and category to a
            // native service).
            "STU_3D419B63" if self.graph(id).index == 0x069a && matches!(node.pos, 7 | 8) => {
                let helpers: Vec<_> = self
                    .machine
                    .snapshot
                    .instances
                    .iter()
                    .filter(|(_, instance)| instance.graph == 0x1040)
                    .map(|(&helper, _)| helper)
                    .collect();
                for helper in helpers {
                    self.destroy(helper)?;
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_22926252"
                if field(&node.fields, "m_67B81D25").is_null()
                    && field(&node.fields, "m_EB35D2F1").is_null() =>
            {
                self.post(id, Event::ExitInstance)?;
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_1C2CC6D5" => self.clear_array(id, node, depth),
            "STU_4C3509FB" | "STU_CBE8BDAA" => self.insert_array(id, node, caller, depth),
            "STU_DA54F8F7" => self.remove_array(id, node, caller, depth),
            "STU_12F5D52D" => {
                let mut complete = true;
                for item in array_field(&node.fields, "m_143D4C5B") {
                    if item.is_object() {
                        complete = self.store(id, node, item, false)? && complete;
                    }
                }
                if complete {
                    self.follow(id, node, "m_outPlug", None, depth)?;
                }
                Ok(complete)
            }
            "STU_3387AB5D" => {
                let Some(value) =
                    self.evaluate(id, node, field(&node.fields, "m_condition"), caller)
                else {
                    return Ok(false);
                };
                self.branch(id, node, caller, truthy(&value), depth)
            }
            "STU_821116A6" => {
                let Some(container) =
                    self.evaluate(id, node, field(&node.fields, "m_814F8EC3"), caller)
                else {
                    return Ok(false);
                };
                let Some(value) = self.evaluate(id, node, field(&node.fields, "m_value"), caller)
                else {
                    return Ok(false);
                };
                let contained = expr::contains(&container, &value);
                self.branch(id, node, caller, contained, depth)
            }
            // `Cond_STU_7DEB522D` 0x7FF78AA858C0: false while the button is
            // disabled; during an edge of its button (`recheck_button_
            // conditions`) true on a press with `m_87F97379` or a release
            // with `m_12A75BC7`; else true while held with `m_00994FF0` or
            // up with `m_F2B4B71D`.
            "STU_7DEB522D" => {
                let Some(button) =
                    self.evaluate(id, node, field(&node.fields, "m_logicalButton"), None)
                else {
                    return Ok(false);
                };
                let button = expr::to_int(&button, -1);
                let flag = |name: &str| field(&node.fields, name).as_u64().unwrap_or(0) != 0;
                let held = self
                    .machine
                    .held_buttons
                    .iter()
                    .any(|&held| i64::from(held) == button);
                let edge = self
                    .machine
                    .current_edge
                    .filter(|edge| i64::from(edge.button) == button);
                let met = !self.disabled(button)
                    && (edge.is_some_and(|edge| {
                        (flag("m_87F97379") && edge.pressed)
                            || (flag("m_12A75BC7") && !edge.pressed)
                    }) || (flag("m_00994FF0") && held)
                        || (flag("m_F2B4B71D") && !held));
                self.branch(id, node, caller, met, depth)
            }
            "STU_1113EBD5" => {
                // A join is only reached through a plug (`follow`).
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("join input origin"),
                );
                Ok(false)
            }
            "STU_4E2BCAAB" => self.state_elapsed(id, node, caller, depth),
            "STU_BC5E4622" => self.cycle_index(id, node, depth),
            "STU_187D5125" => {
                self.stop_abilities(id, depth)?;
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_A807207A" => {
                if !self.blink(id, node)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_FF3471E9" => {
                if !self.velocity_action(id, node)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_0F647E55" => self.assign_team(id, node, depth),
            "STU_42578342" => {
                if !self.write_tag_query(id, node)? {
                    return Ok(false);
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_D49BBD03" => self.set_parent_variable(id, node, depth),
            "STU_147B34C6" => self.end_game(id, node, depth),
            "STU_523EE38D" => self.destroy_entity(id, node, depth),
            "STU_FC3921B1" => self.create_dummy_bot(id, node, depth),
            "STUStatescriptActionCreateEntity" => self.create_entity(id, node, depth),
            "STU_B6E3C77D" => self.create_native_entity(id, node, depth),
            "STU_C1561031" => self.remove_dummy_bot(id, node, depth),
            "STU_4A4BEDAA" => self.place_on_track(id, node, depth),
            "STU_5E019216" => self.start_game_mode(id, node, depth),
            "STU_CFCE55DC" => self.move_body(id, node, depth),
            "STU_545AB3B8" => self.credit_environment(id, node, depth),
            "STU_FFF26F80" => self.set_ability_cooldown_of(id, node, depth),
            "STU_1E93FE1F" | "STU_DC325C52" | "STU_ADAFD7FF" | "STU_99ED4486" => {
                self.action_result(id, node, depth)
            }
            "STU_0BDBC7B2" => self.set_variable_of(id, node, depth),
            "STU_D137ECA0" => self.for_each_index(id, node, depth),
            "STU_A1DF3B2D" => self.related_entities(id, node, depth),
            "STU_08D6BA6E" => {
                self.cast_action(id, node)?;
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            // Restarts the `Anim` state whose handle `m_EDB2BD2A` holds
            // (`vm/timers.rs`). Its bool `m_A9220BE5` (Zenyatta's `0176`,
            // `02F3`) gates the overridden registration's execute
            // (`0x7FF789BCB670`), not the client's (`0x7FF78981C830`), which
            // the server follows. The run follows the out plug whatever the
            // execute did (`0x7FF78AA7EBA0`).
            "STU_6E18DEA0" => {
                let target = field(&node.fields, "m_EDB2BD2A");
                if !target.is_null()
                    && let Some(target) = self.evaluate(id, node, target, caller)
                {
                    self.restart_animation(&target)?;
                }
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STUStatescriptActionSwitch" => self.action_switch(id, node, depth),
            "STU_CEBDAF17" => {
                self.track_stat(id, node);
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STUStatescriptActionCriteria" => {
                self.raise_criteria(id, node);
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            class if SERVER_NO_OPS.contains(&class) => {
                self.follow(id, node, "m_outPlug", None, depth)?;
                Ok(true)
            }
            "STU_621AF478" => self.revive_bodies(id, node, depth),
            "STU_AFBB59E9" => self.report_knockback(id, node, depth),
            _ => self.unhandled_action(id, node, depth),
        }
    }

    /// An action the VM has no model of: the world's no-op answer, a known
    /// no-op, or (tolerating unknowns) one that only follows its out plug;
    /// else refused.
    pub(super) fn unhandled_action(
        &mut self,
        id: u16,
        node: &Node,
        depth: usize,
    ) -> Result<bool, InitFault> {
        let class = node.class.as_str();
        let site = self.site(id, node);
        if let Some(answer) = self.world.no_op_action(class) {
            self.assume(site, class, answer);
        } else if ASSUMED_NO_OPS.contains(&class) {
            self.assume(site, class, "no-op");
        } else if self.tolerates_unknowns() {
            self.assume(site, class, "follows its out plug");
        } else {
            self.report(site, Issue::UnsupportedAction(node.class.clone()));
            return Ok(false);
        }
        self.follow(id, node, "m_outPlug", None, depth)?;
        Ok(true)
    }

    /// A criteria action changes nothing the VM tracks; it tells the world
    /// its identifier ([`World::criteria`]) for each entity it targets (the
    /// owner, or the entities `m_targets` evaluates to: the hero's `01CA`
    /// names his controller for its respawn and spawn lines): a literal, or
    /// an expression that gives one (`0686` node 56, the configurable wheel
    /// choices' `#29862.id(1384)`, the identifier its map gives the action),
    /// with its audience ([`RaisedCriteria::audience`]), read now: the
    /// graphs clear the list right after. An identifier or a target that
    /// can't be evaluated raises nothing: nothing here can fail.
    fn raise_criteria(&mut self, id: u16, node: &Node) {
        let targets = self.voice_targets(id, node);
        if targets.is_empty() {
            return;
        }
        let identifier = match node
            .field("m_identifier.m_identifier")
            .and_then(crate::graph::asset_guid)
        {
            Some(identifier) => Some(identifier),
            None => match self.evaluate_quietly(id, node, field(&node.fields, "m_identifier")) {
                Some(Value::Asset(identifier)) if identifier != 0 => Some(identifier),
                _ => None,
            },
        };
        if let Some(identifier) = identifier {
            let audience = self.criteria_audience(id, node);
            let site = self.site(id, node);
            for target in targets {
                self.world.criteria(
                    site,
                    RaisedCriteria {
                        identifier,
                        target,
                        audience: audience.clone(),
                    },
                );
            }
        }
    }

    /// The entities a criteria action or a voice stimulus state names in
    /// `m_targets`, each once ([`Self::entity_list`]).
    pub(super) fn voice_targets(&mut self, id: u16, node: &Node) -> Vec<u32> {
        self.entity_list(id, node, "m_targets")
    }

    /// The entities a node's field `name` names, each once: the owner
    /// without evaluating it, else what the expression gives (an entity or
    /// a list), none when it can't be evaluated.
    pub(super) fn entity_list(&mut self, id: u16, node: &Node, name: &str) -> Vec<u32> {
        let config = field(&node.fields, name);
        if config.get("$").and_then(Json::as_str) == Some("STU_B5A0CAF0") {
            return vec![self.site(id, node).entity];
        }
        if config.is_null() {
            return Vec::new();
        }
        let items = match self.evaluate_quietly(id, node, config) {
            Some(Value::Array(items)) => items,
            Some(entity @ Value::Entity(_)) => vec![entity],
            _ => return Vec::new(),
        };
        let mut entities = Vec::new();
        for item in items {
            if let Value::Entity(entity) = item {
                if expr::valid_entity(entity) && !entities.contains(&entity) {
                    entities.push(entity);
                }
            }
        }
        entities
    }

    /// A `VoiceStimulus` state (`STU_40E05F6B`) began: its line starts
    /// `m_B0263D2D` seconds later ([`Self::start_voice_line`]). The client's
    /// begin `0x7FF789C53F70` keeps the delay at `+472` and its update
    /// `0x7FF789C54090` returns until it passed.
    fn begin_voice_stimulus(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let delay = self.voice_ms(key.instance, node, "m_B0263D2D");
        self.post_after(key.instance, delay, Event::Timer(key.raw, 1))
    }

    /// The delay of a `VoiceStimulus` state passed: its line starts
    /// ([`World::voice_stimulus`]) and the state finishes as the client's
    /// update `0x7FF789C54090` has it. With a line, `m_73F1803C` takes the
    /// line's length and the margin `m_E0E02BD4` in seconds, `m_0687866A`
    /// fires, and the state finishes once both passed. With none (a stimulus
    /// or target that can't be evaluated among them) it finishes when more
    /// than the margin has passed. The client's next line of the same
    /// request (its voice system's slot `+168`) belongs to the conversations,
    /// which the server doesn't run.
    pub(super) fn start_voice_line(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let margin = self.voice_ms(id, node, "m_E0E02BD4");
        let stimulus = match self.evaluate_quietly(id, node, field(&node.fields, "m_stimulus")) {
            Some(Value::Asset(stimulus)) => stimulus,
            _ => 0,
        };
        let targets = self.voice_targets(id, node);
        let seconds = if stimulus == 0 || targets.is_empty() {
            None
        } else {
            let audience = self.criteria_audience(id, node);
            let request = VoiceRequest {
                stimulus,
                targets,
                audience,
                tick: self.machine.frame,
                server_only: node.server_only,
            };
            self.world.voice_stimulus(site, request)
        };
        let Some(seconds) = seconds else {
            return self.post_after(id, margin + 1, Event::Finish(key.raw));
        };
        let end = Self::milliseconds(seconds) + margin;
        // Posted first: a plug that ends the state takes it away again.
        self.post_after(id, end, Event::Finish(key.raw))?;
        if let Ok(Some(length)) = expr::lvalue(field(&node.fields, "m_73F1803C")) {
            let length = source_key(id, length);
            self.write(length, Value::Float(end as f64 * 0.001))?;
        }
        self.follow(id, node, "m_0687866A", Some(key), 0)?;
        Ok(())
    }

    /// A voice time in whole ms, the VM's clock; 0 for a negative one.
    fn milliseconds(seconds: f64) -> u64 {
        (seconds.max(0.0) * 1000.0).round() as u64
    }

    /// A `VoiceStimulus` state's time field in ms; 0 for one unset, negative
    /// or not evaluated.
    fn voice_ms(&mut self, id: u16, node: &Node, name: &str) -> u64 {
        let config = field(&node.fields, name);
        if config.is_null() {
            return 0;
        }
        Self::milliseconds(self.config_number(id, node, config).unwrap_or(0.0))
    }

    /// The entities a criteria action's `m_297E0B63` lists, in order, each
    /// once: none for no list, all players (`STU_BD2D717B`) or a list that
    /// can't be evaluated.
    fn criteria_audience(&mut self, id: u16, node: &Node) -> Option<Vec<u32>> {
        let config = field(&node.fields, "m_297E0B63");
        if config.is_null() || config.get("$").and_then(Json::as_str) == Some("STU_BD2D717B") {
            return None;
        }
        let entities = match self.evaluate_quietly(id, node, config)? {
            Value::Array(items) => items,
            Value::Entity(entity) => vec![Value::Entity(entity)],
            _ => return None,
        };
        let mut audience = Vec::new();
        for item in entities {
            if let Value::Entity(entity) = item {
                if expr::valid_entity(entity) && !audience.contains(&entity) {
                    audience.push(entity);
                }
            }
        }
        Some(audience)
    }

    /// SetVar (`indexed`) and one pair of SetVars. SetVar stores nothing when
    /// its target or its value is missing; a SetVars pair with a target and
    /// no value stores int 0 (`docs/VARIABLE_ASSIGNMENTS.txt` in
    /// leafall903/ORPHEUS, commit c239a84).
    pub(super) fn store(
        &mut self,
        id: u16,
        node: &Node,
        fields: &Json,
        indexed: bool,
    ) -> Result<bool, InitFault> {
        let target = field(fields, "m_out_Var");
        let value = field(fields, "m_value");
        if target.is_null() || (indexed && value.is_null()) {
            return Ok(true);
        }
        let value = if value.is_null() {
            Value::Integer(0)
        } else {
            let Some(value) = self.evaluate_value(id, node, value, None) else {
                return Ok(false);
            };
            value
        };
        let site = self.site(id, node);
        let Some(output) = self.output_reference(id, node, target) else {
            return Ok(false);
        };
        let target = source_key(id, output.variable);
        if output.index.is_some() || output.member.is_some() {
            if indexed && (!field(fields, "m_key").is_null() || !field(fields, "m_index").is_null())
            {
                self.report(
                    site,
                    Issue::UnsupportedField("indexed SetVar nested output"),
                );
                return Ok(false);
            }
            return self.write_reference(site, target, output.index, output.member, value);
        }
        let key = field(fields, "m_key");
        if indexed && !key.is_null() {
            // A keyed insert: an entry with an equal key is replaced by the
            // new one at the end (`store` in nodes.py).
            let Some(key) = self.evaluate(id, node, key, None) else {
                return Ok(false);
            };
            let mut entries = match self.machine.value(target, None) {
                Value::Map(entries) => entries,
                _ => Vec::new(),
            };
            entries.retain(|(existing, _)| !equal(existing, &key));
            entries.push((key, value));
            self.write(target, Value::Map(entries))?;
            return Ok(true);
        }
        let index = field(fields, "m_index");
        if indexed && !index.is_null() {
            let index = if index.is_object() {
                let Some(value) = self.evaluate(id, node, index, None) else {
                    return Ok(false);
                };
                Some(expr::to_int(&value, 0))
            } else {
                index
                    .as_i64()
                    .or_else(|| index.as_f64().map(|value| value as i64))
                    .or_else(|| index.as_bool().map(i64::from))
                    .or_else(|| index.as_str()?.trim().parse().ok())
            };
            let Some(index) = index else {
                self.report(site, Issue::UnsupportedField("SetVar array index"));
                return Ok(false);
            };
            if let Ok(index) = usize::try_from(index) {
                return self.write_element(site, target, index, value);
            }
        }
        self.write(target, value)?;
        Ok(true)
    }

    /// Set item `index` of the array in `target`, which grows to hold it.
    fn write_element(
        &mut self,
        site: Site,
        target: VarKey,
        index: usize,
        value: Value,
    ) -> Result<bool, InitFault> {
        let mut items = match self.machine.value(target, None) {
            Value::Array(items) => items,
            Value::Null => Vec::new(),
            value => vec![value],
        };
        if index >= usize::from(u16::MAX) {
            self.report(
                site,
                Issue::UnsupportedField("SetVar array exceeds the wire count"),
            );
            return Ok(false);
        }
        self.extend_assignment_array(&mut items, index)?;
        items[index] = value;
        self.write(target, Value::Array(items))?;
        Ok(true)
    }

    fn output_reference(
        &mut self,
        id: u16,
        node: &Node,
        target: &Json,
    ) -> Option<expr::AssignmentTarget> {
        match expr::lvalue(target) {
            Ok(Some(variable)) => {
                return Some(expr::AssignmentTarget {
                    variable,
                    index: None,
                    member: None,
                });
            }
            Ok(None) => {}
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return None;
            }
        }
        let output =
            self.evaluate_with(id, node, |context| expr::nested_lvalue(target, context))?;
        if output.is_none() {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("assignment output"),
            );
        }
        output
    }

    /// Shared by immediate stores and message/start-entry parameter outputs.
    /// An unset output is optional; an unknown non-null output is not a no-op.
    pub(super) fn write_output(
        &mut self,
        id: u16,
        node: &Node,
        target: &Json,
        value: Value,
    ) -> Result<bool, InitFault> {
        if target.is_null() {
            return Ok(true);
        }
        let Some(output) = self.output_reference(id, node, target) else {
            return Ok(false);
        };
        let key = source_key(id, output.variable);
        if output.index.is_none() && output.member.is_none() {
            self.write(key, value)?;
            return Ok(true);
        }
        self.write_reference(self.site(id, node), key, output.index, output.member, value)
    }

    fn write_reference(
        &mut self,
        site: Site,
        target: VarKey,
        index: Option<Value>,
        member: Option<u32>,
        value: Value,
    ) -> Result<bool, InitFault> {
        let mut root = self.machine.value(target, None);
        let slot = if let Some(index) = index {
            let index = expr::to_int(&index, 0);
            // AAB64F0 / E75340 reject reference indices outside [0,1000).
            if !(0..1000).contains(&index) {
                self.report(
                    site,
                    Issue::UnsupportedField("assignment array index outside native limit"),
                );
                return Ok(false);
            }
            let index = index as usize;
            if !matches!(root, Value::Array(_)) {
                // E75340 promotes to a fresh array, not [the old scalar].
                root = Value::Array(Vec::new());
            }
            let Value::Array(items) = &mut root else {
                unreachable!()
            };
            self.extend_assignment_array(items, index)?;
            &mut items[index]
        } else {
            &mut root
        };
        if let Some(member) = member {
            if !matches!(slot, Value::Map(_)) {
                // E75410 discards a non-map value before making a member map.
                *slot = Value::Map(Vec::new());
            }
            let Value::Map(entries) = slot else {
                unreachable!()
            };
            let key = Value::Integer(i64::from(member));
            if let Some((_, existing)) = entries
                .iter_mut()
                .find(|(existing, _)| equal(existing, &key))
            {
                *existing = value;
            } else {
                self.spend("SetVar member insertion")?;
                entries.push((key, value));
            }
        } else {
            *slot = value;
        }
        self.write(target, root)?;
        Ok(true)
    }

    fn extend_assignment_array(
        &mut self,
        items: &mut Vec<Value>,
        index: usize,
    ) -> Result<(), InitFault> {
        if index >= items.len() {
            let extra = index + 1 - items.len();
            self.machine.work_left =
                self.machine
                    .work_left
                    .checked_sub(extra)
                    .ok_or(InitFault::WorkBudget {
                        limit: self.machine.max_work,
                        operation: "SetVar array extension",
                    })?;
            items.resize(index + 1, Value::Null);
        }
        Ok(())
    }

    pub(super) fn begin(&mut self, key: StateKey, depth: usize) -> Result<(), InitFault> {
        let id = key.instance;
        let Some(node) = self.graph(id).state(usize::from(key.raw)) else {
            self.report(
                Site {
                    entity: self.machine.snapshot.entity,
                    instance: id,
                    graph: self.graph(id).index,
                    node: None,
                },
                Issue::MissingState(key.raw),
            );
            return Ok(());
        };
        if let Some(state) = self.state(key).filter(|state| state.active) {
            let kind = state.kind;
            if configured(node, "m_0DBAFD7F") {
                match kind {
                    StateKind::Wait => {
                        self.machine
                            .queues
                            .retain(id, |_, event| event.state() != Some(key.raw));
                        self.state_mut(key).expect("active wait").start_ms = self.machine.now_ms;
                        self.arm_wait(key, node)?;
                    }
                    StateKind::WaitFrames { .. } => self.arm_frame_wait(key, node)?,
                    _ => (),
                }
            }
            if kind == StateKind::ChaseVar && configured(node, "m_9FF96195") {
                self.finish_chase(key, depth)?;
                self.begin_chase(key, node, depth)?;
            }
            if matches!(kind, StateKind::Pulser { .. }) {
                self.pulse(key);
            }
            return Ok(());
        }
        // A state of a state group (`m_stateGroup`) ends the group's other
        // states it lists (`m_4F8F2F3F`, their indices) as it begins. The
        // bundles' one group is `0F4A`'s round (`0069.023`): st54 hands on
        // to st65 by its transition, and st65's capture branch begins st54
        // again for the next objective, which takes st65 down and up anew
        // (the objective's `#9901` and its `079E`). Inference from the data:
        // the two list each other; the client's reader was not traced.
        for other in array_field(&node.fields, "m_4F8F2F3F") {
            let Some(raw) = other.as_u64().and_then(|raw| u16::try_from(raw).ok()) else {
                continue;
            };
            self.end(StateKey { instance: id, raw }, false, depth + 1)?;
        }
        let kind = match node.class.as_str() {
            // These client presentation states use the base state lifecycle on
            // the server, as every state class without a model does in the
            // Python reference (`ow174/game/script/nodes.py`).
            "STUStatescriptState"
            | "STU_9D7BF987"
            // ClientOnlySharedVars (`m_vars`): Small Message `1D7B` and
            // Create HUD Text `1D8A` share the rule's event context
            // (`#19467` Event Player, `#22213` Attacker, Victim…, read by
            // `1B4A`) with the clients; nothing for the server.
            | "STU_1B2CD7F2"
            | "STU_B4CD94F4"
            | "STU_90C3BCEA"
            | "STUStatescriptStateDataFlowMapping"
            | "STU_E13B30A8"
            | "STUStatescriptStateUXPresenter"
            | "STUStatescriptStateAnimatedCamera" => StateKind::Plain,
            // The movement-camera registration: begin 0x7FF7898C0EF0
            // adds this state to component 43's set; the client draws from
            // kept movement records until the graph ends it. Codec none
            // (verified reader 0x7FF78ABF5640; Doomfist.md §2). The server
            // keeps its real lifecycle for server_shows_owner_movement.
            "STU_4773DA56" => StateKind::Plain,
            // Reinhardt's barrier camera (`0095` st45 under st47 `#12006e`,
            // while FIRE holds the barrier's facing): begin/end and slot 15
            // (0x7FF7898C2E50) write its configs (`m_375BA6FE`,
            // `m_5EABB487`, the vector `m_1A18950A`) into an object of the
            // local player's possessed entity only (`+4385` on, `+4388`,
            // `+4392`, `+4400`); nothing of the mover. Codec link (verified
            // reader 0x7FF78AA81D80). Presentation for the owner's client.
            "STU_9163D489" => StateKind::Plain,
            // Their native services query these live registrations. They have
            // no additional state property payload.
            "STU_33A46033" => StateKind::Plain,
            "STU_72DDE005" => StateKind::Attachment,
            // A UX presenter (parent `STUStatescriptStateUXPresenter`) whose
            // runtime vtable (0x7FF78B560B70) differs from its parent's only
            // in boilerplate and slot 58, 0x7FF7899E0240, which fills the
            // presenter's data model (`68B2.01C`, `65F3.01C`) from the local
            // player: presentation, as the base presenter's. Codec none.
            // `13C0` st0, `0CB6` st4, `0160` st12.
            "STU_62755D14" => StateKind::Plain,
            // The controller's `0C90` st82 on the mode's `0692` (setup),
            // `m_80243D28` = owner: its begin (0x7FF789C20DE0) adds one to a
            // count at component 74 `+0x100` of that entity and its end
            // (0x7FF789C21890) takes it away; the count is past the
            // component's mirror (not networked) and no client code reads it
            // (`who_reads.py --component 74 +0x100`, ControllerWorld.md).
            // Codec none. Nothing for the server to keep.
            "STU_D9498E7C" => StateKind::Plain,
            // `0F4A` st104 at the match's end (#59 5): no fields and no
            // registration of its own (the base state, `python tools/stu.py
            // STU_109F9DE0`), so the client runs it plain; a server rule,
            // if any, is the match's end itself, which the server keeps
            // (`lucy_sim::match_flow::MatchFlow::follow`).
            "STU_109F9DE0" => StateKind::Plain,
            // The capture points' `0E8E` stat over time on `m_targets`
            // (`m_B44A42A0`, an `E7FEC166` enum: 41/42 on the two teams
            // while both stand on the point, st35/st36; 17 in st34):
            // server-only, no registration of its own (the base state,
            // `python tools/stu.py
            // STU_63D801B1`), so the client runs it plain. The server keeps
            // no `E7FEC166` stats (docs/dev/loose-ends.md).
            "STU_63D801B1" => StateKind::Plain,
            // `0F4A` st124: no fields and no registration of its own (the
            // base state, `python tools/stu.py STU_7F5C3F95`), so the
            // client runs it plain.
            "STU_7F5C3F95" => StateKind::Plain,
            // The mode graphs' `STU_0FAD550D` (`m_41F2FA6C`, a bool):
            // `0F4A` st34 as a round starts (false, before the
            // ForCodeSynced st33 rows `2271`/`226F`/`2270`), Skirmish's
            // `0D76` rid35 under its `0CBB` from the match's start. No
            // registration of its own (the base state, codec none:
            // `python tools/stu.py STU_0FAD550D`), so the client runs it
            // plain; what the retail server did with it is not in the data.
            "STU_0FAD550D" => StateKind::Plain,
            // A UX presenter: fade in, hold, fade out (`vm/presenter.rs`);
            // the match end's card presenter (`180A` st19) moves on to the
            // next card with it.
            "STU_4BD2E886" => StateKind::Presenter,
            "STU_2F07848F" => StateKind::ScaleTime { on: 0, off: 0 },
            // The authored zero-valued form inherits the base state reader.
            "STU_D9843704"
                if node.is_networked() && node.remote == -1 && {
                    let value = field(&node.fields, "m_0B528B1E");
                    expr::native_shape(value, "STUConfigVarFloat", Some("m_value"))
                        && field(value, "m_value").as_f64() == Some(0.0)
                } =>
            {
                StateKind::Plain
            }
            "STU_BD02E168" if is_client_subgraph_controller(self.graph(id), node) => {
                StateKind::Plain
            }
            // ForCodeSynced publishes to native game-code registration outside
            // the graph. Its VM plugs and empty wire payload use the base state.
            FOR_CODE_SYNCED if is_networked_for_code_synced(node) => StateKind::Plain,
            // Tips register their state key with native presentation code.
            // The graph still runs the base state's plugs and lifecycle.
            "STU_F5A99B2A"
                if node.is_networked()
                    && field(&node.fields, "m_tips")
                        .as_array()
                        .is_some_and(|tips| {
                            !tips.is_empty()
                                && tips
                                    .iter()
                                    .all(|tip| field(tip, "$").as_str() == Some("STUTip"))
                        }) =>
            {
                StateKind::Plain
            }
            // The map entity states (`lucy_script::placed`). Animation
            // alias request (`0D32`'s doors): while it is active the client
            // pushes the alias `m_11E0A658` on the entity's animation
            // component (leafall903/ORPHEUS `ANIMATION_ALIAS_STATE.txt`); the
            // server keeps the base lifecycle and sends the remote state. Its
            // true mode (`m_9507488A`) aborts at once and is not modelled.
            "STU_B1FA9C2A" if field(&node.fields, "m_9507488A").is_null() => StateKind::Plain,
            "STU_7B9E8909" => StateKind::Plain,
            // A voice stimulus is on while its line plays
            // ([`Self::begin_voice_stimulus`]). The client's class
            // (`0x7FF78990DDE0`, `0x7FF78990DE50`) runs only client-only
            // states and instances the server didn't send: it leaves a
            // networked state's line and its end to the server.
            "STU_40E05F6B" => StateKind::Plain,
            // The field of view (Ana's and Widowmaker's zoom, `0B94` st23,
            // `001B` st7) acts on the owner's camera, which the server
            // doesn't have: a plain state, as Python ran it, that its frames
            // carry for the client to run.
            "STU_75D1C308" => StateKind::Plain,
            // The scene tag query state, the spawn picker, the shuffled
            // picker and the placeable remover run the base lifecycle; their
            // work is `vm/entities.rs` (codec `none`).
            "STU_160F2578" | "STU_5E805B5A" | "STU_37072672" | "STU_A3DC6A25" => {
                StateKind::Plain
            }
            // The aim speed (`STU_3716E1D4`): its own begin, end and update
            // (0x7FF7897F6390, 0x7FF7897F63E0, 0x7FF7897F6410) only call
            // 0x7FF789808820, which scales the pose rates of the entity's
            // model (component 43; leafall903/ORPHEUS (MIT) `CorpseTimeScale`
            // in `nodes.py`). The server animates no model: a plain state its
            // frames carry (codec `link`, sent without a link). Soldier: 76's
            // death (`01C7` node 68), `0C8E` st7/st25, the scopes of Ana,
            // Ashe and Widowmaker.
            "STU_3716E1D4" => StateKind::Plain,
            // The mission state (`STU_25CBEFB0`, `1B4A` st0, empty
            // `m_108E51DD`): it shares `STU_9028E035`'s registered-state
            // hooks (begin/end 1B72530/1B725C0 add it to and remove it from
            // its class's list) and link codec (leafall903/ORPHEUS (MIT)
            // `RegisteredState` in `nodes.py`), without a status effect: a
            // plain state, sent like a status without a link.
            "STU_25CBEFB0" => StateKind::Plain,
            // ModelLook is a client scene/model-look registration: native
            // 8BAFA0 adds it, 8BB7C0 replaces changed target/look bindings,
            // and 8BB6D0 removes it. Its reader/writer/block are all empty.
            // Keep the authored lifetime and sync values for that client
            // implementation; a headless server must not invent a renderer
            // or a property payload (BarrierServerNatives.md).
            "STU_7D71FDF3" => StateKind::Plain,
            // The death layer `01CB`'s cameras (codec `none`, no update of
            // their own). STU_D75CDECC's own begin (0x7FF7898CF220) and end
            // (0x7FF7898CF840) post 014B/014C to the viewing client's HUD
            // graph `0250` when the local view is this body. CameraLookAt
            // (`STU_96333BBE`) and `STU_A103C85E` keep the base lifecycle
            // and act through extra slots on the entity's model (component
            // 43, 0x7FF789821920, 0x7FF78988F1C0). None ends by itself; the
            // server has no camera or HUD: plain states its frames carry.
            // `STU_E8D976BE` and `STU_06AB2ECE` (the emote graph `023A`
            // st73, the body's `004B` st23) are the same kind: their begins
            // (0x7FF789AE03F0, 0x7FF7898E3B60, like CameraLookAt's
            // 0x7FF789911920) return before binding or reading a field when
            // 0x7FF789978A30 finds no auxiliary view owner, which the server
            // never has (leafall903/ORPHEUS (MIT) `2dd82f3f`, `ebf576dc`).
            "STU_D75CDECC" | "STU_96333BBE" | "STU_A103C85E" | "STU_E8D976BE" | "STU_06AB2ECE" => {
                StateKind::Plain
            }
            // The same for `STU_D040C3EF` (`023A` st94) bound to its own
            // entity (`m_4A5CA514` = owner()): its begin 0x7FF7899AE1F0
            // returns without the service, and its end 0x7FF7899AB2D0 has
            // no binding to clean up.
            "STU_D040C3EF"
                if expr::native_shape(field(&node.fields, "m_4A5CA514"), "STU_B5A0CAF0", None) =>
            {
                StateKind::Plain
            }
            // An emote's blend tree (`023A` st60): a registered linked state
            // (begin/end 0x7FF789BCAD60/0x7FF789BCADC0 keep the class's
            // ordered list, reader 0x7FF78AA81D80 the link alone, as
            // `STU_9028E035`'s). The client's begin takes the level
            // (`m_level`, node `+240`) and layers the tree (`m_65D335ED`) on
            // the model (0x7FF789BD6030), whose alias lookups then find the
            // emote's animations; the server keeps the tree for its `Anim`
            // lengths. Sent without a link, as the statuses are
            // (leafall903/ORPHEUS (MIT) `4e432ef0`).
            "STU_A875CA49" => StateKind::BlendTree {
                tree: 0,
                level: field(&node.fields, "m_level")
                    .as_u64()
                    .and_then(|level| u8::try_from(level).ok())
                    .unwrap_or(0),
            },
            // The local animation mode (`023A` st95, owner-only, codec
            // `none`): its begin and end (0x7FF78990CA80, 0x7FF78990CDE0)
            // set and clear a mode 0-3 (`m_4DA577AC`) on the client's own
            // model (leafall903/ORPHEUS (MIT) `e79770ba`).
            "STU_58E77FC5"
                if node.remote == -1
                    && field(field(&node.fields, "m_4DA577AC"), "$").as_str()
                        == Some("STUConfigVarInt")
                    && field(field(&node.fields, "m_4DA577AC"), "m_value")
                        .as_i64()
                        .is_some_and(|mode| (0..=3).contains(&mode)) =>
            {
                StateKind::Plain
            }
            // A cosmetic resource (the emote's `1040` st0, codec `none`):
            // its begin and update (0x7FF789D3FAB0, 0x7FF789D3FC40) load
            // and poll the client's resource and fire the ready plug
            // `m_3DE788AE` once it is in. With no link on that plug nothing
            // follows from it: a plain state (leafall903/ORPHEUS (MIT)
            // `e655aed5`). A linked ready plug is not supported.
            "STU_ABEDF4B8" if node.links("m_3DE788AE").next().is_none() => StateKind::Plain,
            "STUStatescriptStateHealthPool" if health_pool_form(node).is_some() => {
                StateKind::HealthPool { pool: None }
            }
            "STU_E56BA8D8" if node.is_networked() && node.remote == -1 => {
                StateKind::TargetTag { effect: None }
            }
            // [INFERENCE] Only Lucy's explicit collapsed firing host admits
            // these no-remote-index AI states (`0B92` positions 6 and 16).
            // E88BA88B has NO own client registration: its inherited base160,
            // all-null empty codec proves no retail-server behavior. Keep
            // base plugs/lifetime and the direction it aims along
            // (`Component::ai_facing`); native Rust supplies the firing.
            // Their authored client/server flags still make is_networked()
            // true; the absent remote index is the transport boundary here.
            "STU_E88BA88B" | "STU_066B4605"
                if node.remote == -1
                    && self.world.collapsed_ai_host(self.site(id, node)) =>
            {
                StateKind::CollapsedAi
            }
            "STU_066B4605" if self.has_no_ai_control_target(id, node) => StateKind::Plain,
            "STUStatescriptStateBooleanSwitch" => StateKind::BooleanSwitch(false),
            "STU_B591EBFE" => StateKind::DelayedSwitch {
                current: false,
                undecided: true,
            },
            "STU_DEBD057B" => StateKind::Switch { case: None },
            "STU_01178155" => StateKind::ActiveQuery,
            "STUStatescriptStateGamePadVibration" => StateKind::GamePadVibration,
            "STU_37D754C8" | "STUStatescriptStateSubScript" => StateKind::SubScript { child: None },
            "STUStatescriptStateGameMessageEntry" => StateKind::MessageIdle,
            "STUStatescriptStateWait" => StateKind::Wait,
            "STU_E3CEF6B9" => StateKind::ServerFrames,
            "STU_9C9A422A" => StateKind::Defer,
            "STU_B9898052" => match self.state(key).map(|state| state.kind) {
                // The pulse count carries over from earlier activations.
                Some(kind @ StateKind::Pulser { .. }) => kind,
                // The begin pulses it at once.
                _ => StateKind::Pulser {
                    pulses: 0,
                    pulsed_ms: self.machine.now_ms,
                },
            },
            "STU_E4A30BCF" => StateKind::DisableButton { button: 0 },
            "STU_D7F9E1C3" | "STU_D3CDCF04" => StateKind::HeldButton { button: None },
            "STUStatescriptStateMoveTo" => StateKind::MoveTo,
            "STU_4BBC5D09" => StateKind::GrappleCast,
            "STU_1F5ED928" => StateKind::NavPath,
            "STU_92ED01D0" => StateKind::Ledge,
            "STU_798B41F4" => StateKind::WallClimb,
            // 54A1A6B6 has the base lifecycle and only a camera interface
            // (vtable B533CD8 slots55..57: 8B7110/820050/820400).
            // It changes neither commands nor physical movement.
            "STU_54A1A6B6" => StateKind::Plain,
            "STU_C168636D" => StateKind::Turn,
            "STU_A9C4FF83" => StateKind::Hover,
            "STU_6154B909" => StateKind::Rise,
            "STU_C1BA7545" => StateKind::Flight,
            // The scoped heroes' zoom-in input flag (Widowmaker `001B`
            // st103, Ana `0B94` st78, Ashe `14FC` st111; codec none). The
            // client's begin puts the state on its instance's update list
            // (`0x7FF78AA82DC0`); each frame its update (`0x7FF789808F70`)
            // writes `m_9A86AC74` (`#27203e`/`#27204e`/`#27205e`, set by no
            // graph, `&& #169 < 1.0`: the zoom is still coming in) as a byte
            // into component 43 `+0x270`, and its end clears it
            // (`0x7FF7897F64C0`). Only the client's own aim code reads that
            // byte (`0x7FF789671DA0`, with the mouse look scale at `+0x274`
            // that the input sampler applies); the server gets the commands
            // it shaped. So it is a plain state here: its activity goes out
            // in the owner frames, its value is the client's.
            "STU_D1BF5FA6" => StateKind::Plain,
            // A beam effect from a hardpoint to an entity variable's point
            // (Widowmaker's hook rope, `005A` st7/st53; codec none): the
            // client's presentation alone.
            "STU_9932D728" => StateKind::Plain,
            "STU_ECAEE401" => StateKind::AiMove,
            // The AI movement state's goals (`STU_B28C2E5E` move-to
            // `194D744E` and the unnamed `2C18F116`, `STU_627A461C` face-to
            // `AB9B30EF`): no registration of their own (the client runs the
            // base state); the `STU_ECAEE401` above them reads them
            // (`resolve_ai_move`). Data holders here.
            "STU_194D744E" | "STU_2C18F116" | "STU_AB9B30EF" => StateKind::Plain,
            "STU_41B3FC2B" => StateKind::Rewind {
                end_ms: 0,
                frames: 0,
            },
            "STU_CF950CB5" => StateKind::Recorder,
            "STU_D74D4F47" => StateKind::WaitFrames { target: 0 },
            "STU_91EF24A9" => StateKind::AiCandidate { selected: false },
            "STUStatescriptStateLogicalButton" => StateKind::LogicalButton { down: false },
            "STUStatescriptStateStack" | "STU_A97E6999" => StateKind::Stack {
                top: false,
                under: false,
            },
            "STUStatescriptStateAbility" => StateKind::Ability { flags: 0 },
            "STU_316CFEF2" => StateKind::MovementMod,
            "STU_64CFBC4E" => StateKind::EyeOffset,
            "STU_5AFB02C7" | "STU_CA861E44" => StateKind::Possession { controller: None },
            "STU_96F1DBCF" if is_owner_movement_sampler(node) => {
                match self.state(key).map(|state| state.kind) {
                    Some(kind @ StateKind::MovementSample(_)) => kind,
                    _ => StateKind::MovementSample(0),
                }
            }
            "STUStatescriptStateAnim" => StateKind::Anim,
            "STU_691BFA55" | "STU_7CA2FBAF" => StateKind::Effect,
            // Record 741, vtable 0x7FF78B55EA78: begin/update/event and
            // writer/reader/block are nullsubs. After-begin 0x7FF7899CFBD0
            // removes and rebuilds component 83's client look stacks
            // (0x7FF7899D0F20/0x7FF7899D0470); dependency changes repeat
            // that hook. End only cleans up renderer records, never
            // finishes the state. No component mirror or server output:
            // keep the graph's activity, not guessed targets or colours.
            "STU_DC80F7E6" => StateKind::LookModifier,
            "STU_38EE1100" => StateKind::SendMessage,
            "STUStatescriptStateCosmeticEntity" => StateKind::CosmeticEntity,
            "STUStatescriptStateChaseVar" => StateKind::ChaseVar,
            "STU_2F4E2E3F" => StateKind::Watch,
            "STUStatescriptStateTrackTargets" => StateKind::TrackTargets,
            "STUStatescriptStateRayCast" | "STUStatescriptStateTrackRay" => StateKind::Ray,
            interception::CLASS => StateKind::Interception,
            "STU_FBFF5DE7" => StateKind::WallCheck,
            "STU_96F571ED" => StateKind::AreaResidency,
            "STU_4C96470A" if landing::is_landing(node) => StateKind::Landing,
            "STU_4C96470A" => StateKind::PlacementPrompt { frozen: 0 },
            "STU_6C7C71D8" | "STU_41484EE1" => StateKind::PlacementProbe { values: [0; 4] },
            "STU_C3CA88AA" => StateKind::FreePlace(teleport::FreePlace::default()),
            "STU_746F8777" => StateKind::Teleport(teleport::Teleport::default()),
            "STU_43DB06B1" => StateKind::Placement {
                frozen: 0,
                result: placement::PlacementResult::default(),
            },
            "STU_9935FBC8" => StateKind::ViewLimits { radians: [0; 6] },
            "STUStatescriptStateShockwave" => StateKind::Shockwave,
            "STUStatescriptStateBlinkEffect" => match self.state(key).map(|state| state.kind) {
                Some(kind @ StateKind::Blink { .. }) => kind,
                _ => StateKind::Blink { frame: 0 },
            },
            "STU_0A6BE10E" if filter_array::is_runnable_filter_array(node) => {
                StateKind::FilterArray
            }
            "STU_0E913A0B" => StateKind::HeroSelect,
            // ForCode (the strict form of ForCodeSynced `STU_CD46AF93`): it
            // registers its rows (identifier, value) for native game code to
            // read and has no payload (codec "none"); its plugs and
            // lifecycle are the base state's (leafall903/ORPHEUS (MIT),
            // `docs/FOR_CODE_BINDINGS.txt`: D44CA0 registers, D0D8B0 reads
            // the first match, D44CD0 removes). On the server the native
            // readers are the match's Rust code, which reads the graph's
            // variables itself; so it runs as a plain state. The forms with
            // transport sync (`m_598E32D5`, `m_0582B0E4`) are not known.
            FOR_CODE
                if field(&node.fields, "m_598E32D5").as_u64().unwrap_or(0) == 0
                    && field(&node.fields, "m_0582B0E4").as_u64().unwrap_or(0) == 0 =>
            {
                StateKind::Plain
            }
            "STUStatescriptStateModifyHealth" => StateKind::ModifyHealth { last_ms: 0 },
            "STU_9028E035" => StateKind::Status,
            // The Workshop's Unkillable and Invincible (`vm/statuses.rs`).
            "STU_61FE0F01" => StateKind::Unkillable,
            "STU_D07EBF01" => StateKind::Invincible,
            "STUStatescriptStateCombatModFilter" => StateKind::CombatMod,
            "STU_431F3FCC" => StateKind::ApplyAura,
            // The assist credit (`vm/statuses.rs`): Biotic Grenade's
            // auras (`0C72` st7, `0B99` st7), Discord and Harmony Orbs, the
            // Biotic Field's heal and 26 more.
            "STU_0DB9E66B" => StateKind::Assist,
            // Biotic Grenade's auras (`0C72` st9, `0B99` the same): it
            // takes the aura's source (`m_source`, `STU_DFAB9029` of #18763
            // and the instigator) into #18779, which only the aura's health
            // change reads (`m_A3A0BDD6`, unread). It changes nothing the
            // server tracks; assumed plain.
            class @ "STU_85124386" => {
                self.assume(self.site(id, node), class, "plain state");
                StateKind::Plain
            }
            // The Biotic Orbs' `10FF` rid10 and `1100` rid8, while the orb
            // has targets: the client's begin sets its component 50
            // `+0x3AC` to `m_67E8FF48` (0.275) and its end back to 1
            // (`0x7FF789C6C7D0`, `0x7FF789C6CAA0`; BioticOrb.md §2, §4, §6),
            // a replicated field no client code was found to read: the
            // projectile's speed scale, as an assumption (the orb slows
            // while it tethers a body). The world flies the projectile at
            // that scale (`World::set_projectile_speed`).
            "STU_D3F71FCF" => StateKind::ProjectileSpeed,
            // TrackStatTime: the seconds it runs go to its stats
            // (`vm/stats.rs`).
            "STU_441B50E4" => StateKind::StatTime,
            // Server-only states (no registration of their own: the client
            // runs the base state, codec `none`), with a meaning the data
            // doesn't tell: `STU_F08E1453` names the owner (`m_64C3E07E`) in
            // 23 graphs (Tracer's Recall `001A` st26, Zarya's `0256` st10,
            // the body's `01CB` st35), beside an entity control
            // (`STU_33A46033`); what it does on the server is unknown. A
            // plain state, as an assumption.
            "STU_F08E1453" => {
                self.assume(
                    self.site(id, node),
                    &node.class,
                    "plain state (server-only, meaning unknown)",
                );
                StateKind::Plain
            }
            // The pickup pair (server-only, `vm/pickups.rs`): the health
            // pack's pickup `0046` st5 and the hurt body's search `0033`
            // st11 for the pickup it touches.
            "STU_913C09E4" => StateKind::Pickup,
            "STU_87621906" => StateKind::PickupSearch { found: None },
            "STUStatescriptStateCreateEntity" | "STUStatescriptStatePet" => {
                StateKind::CreateEntity { entity: None }
            }
            // A wait the server ends (`begin_server_wait`, `end_wind_up`).
            "STU_54FEB21C" => StateKind::Plain,
            // An actor's uniform scale (`begin_uniform_scale`).
            "STU_757BBC46" => StateKind::Plain,
            class if ASSUMED_PLAIN_STATES.contains(&class) => StateKind::Plain,
            class if ASSUMED_INERT_STATES.contains(&class) => StateKind::Plain,
            // Scope states (`vm/scopes.rs`): a scope instance per target
            // (`STU_550D0C5C`) or per listed value (`STU_77E13026`), or
            // the played graph on each target (`STU_CB4905E9`).
            "STU_550D0C5C" | "STU_77E13026" | "STU_CB4905E9" => StateKind::Scope,
            "STU_49FE0019" => StateKind::TrackMove { last_ms: 0 },
            "STUStatescriptStateWeaponVolley" => StateKind::WeaponVolley {
                volleys: 1,
                offset_ms: 0,
                ammo0: 0,
                ammo_var: None,
            },
            class if self.tolerates_unknowns() => {
                self.assume(self.site(id, node), class, "plain state");
                StateKind::Plain
            }
            _ => {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedState(node.class.clone()),
                );
                return Ok(());
            }
        };
        let previous = self.state(key);
        let activation = previous.map_or(1, |state| state.activation.wrapping_add(1));
        let buffered_press = previous.and_then(|state| state.buffered_press);
        for raw in raw_indices(array_field(&node.fields, "m_exclusiveStateIndices")) {
            self.end(StateKey { instance: id, raw }, false, depth + 1)?;
            self.drop_begin(id, raw);
        }
        self.machine.snapshot.instances[&id].states.insert(
            key.raw,
            State {
                active: true,
                activation,
                start_ms: self.machine.now_ms,
                buffered_press,
                ..State::dormant(kind)
            },
        );
        match kind {
            StateKind::GamePadVibration => self.post(id, Event::Finish(key.raw))?,
            StateKind::CollapsedAi => {
                self.assume(
                    self.site(id, node),
                    &node.class,
                    "[INFERENCE] collapsed AI-host lifetime",
                );
                // Read at the begin only: `0B92` pos6 names #7139, which its
                // pos11 sets once, before the state can start.
                let direction = field(&node.fields, "m_EDA78B80");
                if node.class == "STU_E88BA88B" && !direction.is_null() {
                    if let Some(Value::Vector(direction)) = self.evaluate(id, node, direction, None)
                    {
                        self.machine.ai_facings.insert(key, direction);
                    }
                }
            }
            StateKind::Plain if node.class == "STU_066B4605" => {
                // The absent AI relation finishes through the current clock's event queue.
                self.post(id, Event::Finish(key.raw))?;
            }
            StateKind::HealthPool { .. } => self.begin_health_pool(key, node)?,
            StateKind::TargetTag { .. } => self.begin_target_tag(key, node)?,
            StateKind::BooleanSwitch(_) => {
                let Some(value) =
                    self.evaluate(id, node, field(&node.fields, "m_condition"), Some(key))
                else {
                    return Ok(());
                };
                let current = truthy(&value);
                self.state_mut(key).expect("active switch").kind =
                    StateKind::BooleanSwitch(current);
                self.enter_branch(key, node, current, depth)?;
            }
            StateKind::DelayedSwitch { .. } => self.begin_delayed_switch(key, node, depth)?,
            StateKind::Switch { .. } => {
                let Some(case) = self.switch_case(key, node) else {
                    return Ok(());
                };
                self.state_mut(key).expect("active switch").kind = StateKind::Switch { case };
                self.follow(id, node, &case_path(case), Some(key), depth)?;
            }
            StateKind::SubScript { .. } => {
                let child = self.spawn_child(key, node)?;
                self.state_mut(key).expect("active subscript").kind =
                    StateKind::SubScript { child };
            }
            StateKind::MessageIdle => {
                self.follow(id, node, "m_33DA5163", Some(key), depth)?;
            }
            StateKind::Wait => self.arm_wait(key, node)?,
            StateKind::ServerFrames => self.arm_server_frames(key, node)?,
            StateKind::Defer => self.begin_defer(key, node)?,
            StateKind::Pulser { .. } => self.pulse(key),
            StateKind::DisableButton { .. } => self.begin_disable_button(key, node, depth)?,
            StateKind::HeldButton { .. } if node.class == "STU_D3CDCF04" => {
                self.begin_hold_button(key, node)?;
            }
            StateKind::HeldButton { .. } => self.begin_ai_fire(key, node)?,
            StateKind::MoveTo => self.begin_move_to(key, node),
            StateKind::Flight => self.begin_flight(key, node),
            StateKind::GrappleCast => self.begin_grapple(key, node, depth)?,
            StateKind::NavPath => self.begin_nav_path(key, node)?,
            StateKind::Ledge => self.begin_climb(key, node, true)?,
            StateKind::WallClimb => self.begin_climb(key, node, false)?,
            StateKind::Turn => self.begin_turn(key, node)?,
            StateKind::Hover => {
                self.hover_block(key, node);
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::Rise => {
                self.rise_block(key, node);
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::AiMove => self.resolve_ai_move(key, node),
            StateKind::Recorder => self.begin_recorder(key, node)?,
            StateKind::Rewind { .. } => self.begin_rewind(key, node)?,
            StateKind::WaitFrames { .. } => self.arm_frame_wait(key, node)?,
            StateKind::AiCandidate { .. } => {
                let site = self.site(id, node);
                if let Some(selected) = self.world.selects_ai_behavior(site) {
                    self.state_mut(key).expect("active AI candidate").kind =
                        StateKind::AiCandidate { selected };
                    if selected {
                        self.follow(id, node, "m_6F92F4BD", Some(key), depth)?;
                    }
                } else {
                    self.report(site, Issue::UnsupportedField("AI behavior selection"));
                }
            }
            StateKind::LogicalButton { .. } => self.enter_button(key, node, depth)?,
            StateKind::Stack { .. } => self.begin_stack(key, node, depth)?,
            StateKind::Ability { .. } => {
                self.restart_cooldown(key, node, depth)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::MovementSample(previous) => {
                self.update_movement_sample(key, node, previous, false)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::EyeOffset => {
                self.register_tick(key, self.machine.now_ms);
                self.apply_eye_offset(key, node, false);
            }
            StateKind::Possession { .. } => {
                let controller = self.begin_possession(key, node);
                self.state_mut(key).expect("active possession").kind =
                    StateKind::Possession { controller };
            }
            StateKind::Anim => self.arm_animation(key, node, depth)?,
            StateKind::BlendTree { .. } => self.begin_blend_tree(key, node),
            StateKind::SendMessage => self.begin_send_state(key, node)?,
            StateKind::CosmeticEntity => self.begin_cosmetic(key, node, depth)?,
            StateKind::ChaseVar => self.begin_chase(key, node, depth)?,
            StateKind::Watch => {
                let seen = self.evaluate(id, node, field(&node.fields, "m_B7A3CF78"), Some(key));
                self.state_mut(key).expect("active Watch").watch_seen = seen;
            }
            StateKind::FilterArray => self.begin_filter_array(key)?,
            StateKind::HeroSelect => self.refresh_hero_select(key),
            StateKind::WeaponVolley { .. } => self.begin_volley(key, node, depth)?,
            StateKind::TrackTargets => self.begin_track_targets(key, node)?,
            StateKind::Ray => self.begin_ray(key, node, depth)?,
            StateKind::Interception => self.begin_interception(key, node),
            StateKind::Attachment => self.begin_attachment(key, node),
            StateKind::WallCheck => self.begin_wall_check(key, node)?,
            StateKind::AreaResidency => self.begin_area_residency(key, node)?,
            StateKind::Landing => self.begin_landing(key, node)?,
            StateKind::PlacementPrompt { .. } => self.begin_placement_prompt(key),
            StateKind::PlacementProbe { .. } => self.begin_placement_probe(key, node, depth)?,
            StateKind::Placement { .. } => self.begin_placement(key, node, depth)?,
            StateKind::FreePlace(_) => self.begin_free_place(key, node, depth)?,
            StateKind::Teleport(_) => self.begin_teleport(key, node)?,
            StateKind::ViewLimits { .. } => self.refresh_view_limits(key),
            StateKind::Shockwave => self.begin_shockwave(key, node)?,
            StateKind::ModifyHealth { .. } => self.begin_modify_health(key, node)?,
            StateKind::Status => self.begin_status(key, node),
            StateKind::Unkillable => self.begin_unkillable(key, node),
            StateKind::Invincible => self.begin_invincible(key, node),
            StateKind::ProjectileSpeed => self.begin_projectile_speed(key, node),
            StateKind::CombatMod => self.begin_combat_mod(key, node),
            StateKind::Assist => self.begin_assist(key, node),
            StateKind::ApplyAura => {
                self.refresh_auras(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::Presenter => self.begin_presenter(key, node),
            StateKind::ScaleTime { .. } => self.begin_scale_time(key, node),
            StateKind::Scope => self.begin_scope(key, node, depth)?,
            StateKind::TrackMove { .. } => self.begin_track_move(key, node)?,
            StateKind::CreateEntity { .. } if node.class == "STUStatescriptStatePet" => {
                self.begin_pet(key, node)?;
            }
            StateKind::CreateEntity { .. } => self.begin_create_entity(key, node)?,
            StateKind::Pickup => self.begin_pickup(key, node),
            StateKind::PickupSearch { .. } => {
                self.search_pickup(key, node, true)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::Plain if node.class == "STU_160F2578" => {
                if !self.write_tag_query(id, node)? {
                    return Ok(());
                }
            }
            StateKind::Plain if node.class == "STU_37072672" => {
                if !self.pick_shuffled(id, node)? {
                    return Ok(());
                }
            }
            StateKind::Plain if node.class == "STU_A3DC6A25" => {
                if !self.remove_placeables(id, node)? {
                    return Ok(());
                }
            }
            StateKind::Plain if node.class == "STU_40E05F6B" => {
                self.begin_voice_stimulus(key, node)?;
            }
            StateKind::Plain if node.class == "STU_54FEB21C" && is_server_ended(node) => {
                self.end_wind_up(key, node)?;
            }
            StateKind::Plain if node.class == "STU_54FEB21C" => {
                self.begin_server_wait(key, node)?;
            }
            StateKind::Plain if node.class == "STU_757BBC46" => {
                self.begin_uniform_scale(key, node);
            }
            StateKind::Plain if ASSUMED_PLAIN_STATES.contains(&node.class.as_str()) => {
                self.assume(self.site(id, node), &node.class, "plain state");
            }
            StateKind::Plain if super::for_code_transport(node) => {
                self.assume(self.site(id, node), &node.class, "rows without transport");
            }
            StateKind::Plain if ASSUMED_INERT_STATES.contains(&node.class.as_str()) => {
                self.assume(self.site(id, node), &node.class, "no effect");
            }
            StateKind::Plain
            | StateKind::MovementMod
            | StateKind::Effect
            | StateKind::LookModifier
            | StateKind::Blink { .. }
            | StateKind::ActiveQuery
            | StateKind::StatTime => {}
        }
        self.follow(id, node, "m_onBeginPlug", Some(key), depth)?;
        self.follow(id, node, "m_subgraphPlug", Some(key), depth)?;
        self.try_complete(key, node, depth)
    }
}
