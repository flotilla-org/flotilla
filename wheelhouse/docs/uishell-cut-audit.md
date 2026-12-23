# UI Shell Cut Audit

This pass treats `uishell` as the only product target in this tree. The original RAD Debugger repository remains the external reference/oracle.

## Current Shape

`native/src/uishell/uishell_main.c` still builds a broad RAD-derived unity:

- platform/window/render/UI: `base`, `win32`, `window_manager`, `font_provider`, `render`, `font_cache`, `draw`, `ui`
- shell data/file views: `content`, `file_stream`, `text`, `mutable_text`
- config/panels/commands: `config`, `mdesk`, `raddbg_core`, `raddbg_eval`, `raddbg_widgets`, shell metadata/dispatch/views
- debugger/debug-info scaffolding: `dbg_engine`, `eval`, `eval_visualization`, `dbg_info`, `arch`, `rdi`

The visible shell currently uses text/binary file views, panels, menus, config, windowing, rendering, and file/content caches. The binary file view is a raw byte/hex viewer; executable/object-format readers are no longer part of the shell unity build. The broad debugger runtime/debug-info conversion stack is now stubbed or removed; remaining debugger-shaped headers stay only because the temporary RAD register compatibility packet, evaluator scaffolding, fonts/icons/theme tables, and shared widgets still reference those types.

## Landed Cuts

### Drop `app_ui_tables.c` from the shell unity build

Result: succeeded. `raddbg_core.c` no longer compiles the generic watch/query table renderer under `UI_SHELL_APP`; shell tabs named `text` and `binary` dispatch through registered shell view hooks. A shell-only no-op `rd_view_ui__null` definition now supplies the sentinel view hook that RAD normally got from `raddbg_views.c`.

Build gate:

```sh
bash native/build.sh uishell
```

Implication: `EV_*` table-view interaction types are no longer needed by shell tab rendering itself. `eval`/`eval_visualization` still remain in the shell build because file expressions, text expand hooks, pending file probing, settings evaluation, and generated/scaffolded RAD core paths still reference them.

### Delete inactive RAD view/table files

Result: succeeded. With the local RAD product target removed, `native/src/app_ui/app_ui_tables.*` and `native/src/raddbg/raddbg_views.*` were only reachable through inactive non-shell include gates. Those include gates have been removed from `raddbg_inc.*`, and the inactive files have been deleted from this shell tree.

### Remove inactive generic watch/table renderer from RAD core

Result: succeeded. The large `#if !defined(UI_SHELL_APP)` watch/table branch inside `rd_view_ui` has been removed. `raddbg_core.c` no longer references the deleted `APPUI_*` table types or `app_ui_table_*` helpers; the active shell path now flows from `pending` directly to the shell-registered visualizer hooks.

### Specialize RAD-facing scaffolding to the shell preprocessor path

Result: succeeded. `native/src/raddbg/raddbg_core.c`, `native/src/raddbg/raddbg_core.h`, `native/src/raddbg/raddbg_eval.c`, and `native/src/raddbg/raddbg_widgets.c` have been mechanically run through the `UI_SHELL_APP` preprocessor path. This removes inactive local RAD branches from these files without touching platform/window/render/UI layers.

### Collapse shell entry identity constants

Result: succeeded. `native/src/uishell/uishell_main.c` no longer defines `UI_SHELL_APP` or carries fallback RAD identity constants. The entry file now directly defines the shell title, config magic, data folder, default user/project paths, and log names.

### Replace runtime-visible inherited RAD identity strings

Result: succeeded. The shell entry now overrides the inherited crash-report link text, macOS POSIX IPC prefix, and Windows crash dump filename. The macOS native app menu also derives its app and quit labels from `BUILD_TITLE` instead of hardcoded RAD Debugger strings. Shared platform files keep neutral macro defaults so the shell values stay product-owned.

### Remove generated RAD command-info table

Result: succeeded. The shell-specialized command path uses `UIShell_CmdInfo`, so the generated `rd_cmd_kind_info_table` was dead. The source generator block was removed from `native/src/raddbg/raddbg.mdesk`, then `native/build.sh meta uishell` regenerated `native/src/raddbg/generated/raddbg.meta.*` without `RD_CmdKindInfo`, `RD_Query`, or the debugger command-info table. The generated UI/theme/icon tables remain because the shell still uses them.

### Make active commands and default bindings shell-owned

Result: succeeded. The remaining enum-based command pushes in shell views now use name-based shell commands, so active command emission no longer depends on the generated `RD_CmdKind` enum. The generated `RD_CmdKind` enum, generated `rd_default_binding_table`, and stale `RD_DefaultBindingTable` `.mdesk` source block have been removed. Default binding reset uses `uishell_default_binding_table`, and shell command query metadata no longer carries the inherited `D_EntityKind` field.

Implication: command catalog, command dispatch, and default keybinding data are now shell-owned in `native/src/uishell/uishell_commands.h` and `native/src/uishell/uishell_dispatch.h`. The queue, keymap, query, and menu plumbing is still RAD-derived and name-based.

### Make active vocabulary shell-generated

Result: succeeded. `native/src/uishell/uishell.mdesk` now owns the active shell vocabulary source and generates `native/src/uishell/generated/uishell.meta.*`, including `uishell_vocab_info_table`. RAD core consumes this through the app-level `RD_APP_VOCAB_INFO_TABLE` hook and also seeds command labels/icons from `uishell_cmd_info_table`.

The old `RD_VocabTable` source table and `rd_vocab_info_table` data block have been removed from `native/src/raddbg/raddbg.mdesk`, and regenerated `native/src/raddbg/generated/raddbg.meta.*` no longer declares or defines the 361-entry debugger vocabulary table. `RD_VocabInfo` is now an explicit shared type in `native/src/raddbg/raddbg_core.h` because the shell-generated vocabulary table and shared vocabulary map still use that row shape.

### Remove stale RAD fixed-tab, schema, command, register-array, and README metadata

Result: succeeded. `native/src/raddbg/raddbg.mdesk` no longer defines the old RAD fixed-tab tables, RAD config schema table, generated command table, generated register slot name/range arrays, or generated README markdown. Regenerated `native/src/raddbg/generated/raddbg.meta.*` no longer emits `RD_CmdKind`, `RD_CmdKindInfo`, `RD_Query`, default bindings, RAD vocabulary data, fixed-tab fast-path arrays, RAD schema metadata, or generated register slot lookup arrays.

Implication: active commands, default bindings, menu/open-tab policy, view listing, schemas, vocabulary, and app register-slot lookup are shell-owned. `native/src/raddbg/generated/raddbg.meta.*` is now limited to shared icon, code-color, theme, font, and app-icon generated data.

### Move register and vocabulary compatibility types out of RAD metadata

Result: succeeded. `RD_RegSlot`, the temporary `RD_Regs` compatibility packet, and `RD_VocabInfo` are now explicit types in `native/src/raddbg/raddbg_core.h` instead of generated output from `native/src/raddbg/raddbg.mdesk`. The RAD metadesk source no longer contains `RD_RegTable`, `@enum RD_RegSlot`, `@struct RD_Regs`, or `@struct RD_VocabInfo`, and regenerated `native/src/raddbg/generated/raddbg.meta.*` no longer emits those types.

Implication: the remaining temporary register packet is still broad and still carries debugger fields because shared compiled scaffolding references those fields, but it is no longer a generated metadata dependency. Future field removal can now happen with direct code edits and compiler feedback.

### Remove register-layout metadata from shell slot lookup

Result: succeeded. `uishell_app_reg_slot_info_table` now contains only shell slot names, not byte ranges into `RD_Regs`. Query numeric fill for the shell address/file-offset slot now assigns `rd_regs()->vaddr` explicitly instead of copying bytes through an app-provided register range.

Implication: shell register metadata no longer needs to mirror a separate temporary `RD_Regs` compatibility layout. The generated all-fields `rd_regs_lit_init_top` macro was also removed from `native/src/raddbg/raddbg.mdesk`; regenerated RAD metadata no longer emits it, and the shell uses its explicit `UISHELL_REGS_LIT_INIT_TOP`.

### Trim app-facing register and command flag enums

Result: succeeded. `RD_AppRegSlot` was first trimmed to only shell-relevant app register slots, then replaced by the shell-owned `UIShell_AppRegSlot` at the shared command/query boundary. The debugger-only app slots for machine/process/thread/module/control entity, eval/debug-info ranges, debug-info keys, PID, disassembly preference, and similar debugger payloads were dead and have been removed. The old `RD_CmdKindFlag_ListInIPCDocs` flag was also removed because the shell has no IPC documentation command listing path.

Implication: shared command/query metadata still flows through an app-level command info snapshot, but its query slot field is now shell-owned instead of carrying unused debugger vocabulary.

### Make binding-version remaps shell-generated

Result: succeeded. `native/src/uishell/uishell.mdesk` now owns the old-keymap command-name compatibility aliases that still apply to the shell: `commands`, `load_user`, `load_profile`, `load_project`, and `open_profile`. RAD core reads them through the `RD_APP_BINDING_VERSION_REMAP_*` app hooks.

Implication: stale debugger-only keybinding aliases such as breakpoint and debug-info source switching remaps are gone from this tree. Keymap loading keeps shell-relevant migration behavior without keeping debugger command compatibility alive.

### Remove stale RAD TODO block from shell entry

Result: succeeded. `native/src/uishell/uishell_main.c` no longer carries the inherited RAD debugger TODO/recently-completed note block above the build options.

### Stop starting the demon/control runtime

Result: succeeded. `native/src/uishell/uishell_main.c` no longer calls `dmn_init()`, `d_set_wakeup_hook(...)`, or `d_init()`, so the shell does not start the demon/control runtime or debug-engine runtime. The shell no longer includes the demon layer at all, and the old manual demon/debug-engine init macros are gone from the shell entry point. RAD-derived UI code that still names `D_*`/`DI_*` APIs is served by `native/src/uishell/uishell_debug_stubs.c`.

### Remove the local `raddbg` build target

Result: succeeded. `native/build.sh` no longer has a standalone `raddbg` app target. The macOS `bundle` target remains, but now packages `uishell` into `UI Shell.app` using shell-owned plist metadata. The original RAD repository remains the debugger reference.

### Remove non-shell tool build targets

Result: succeeded. `native/build.sh` now exposes only the product shell app targets (`uishell`, macOS `bundle`) plus the existing `meta` generator path. `native/build.bat` defaults to and exposes only `uishell` on Windows. Local `radbin`, `torture`, `raddump`, scratch/mule, `radlink`, and debugger targets no longer compile from this repo, so they cannot act as preservation gates for debugger/linker/tooling code.

### Delete unused app/tool source trees

Result: succeeded. The dependency-checked source deletion pass removed `native/src/radbin`, `native/src/raddump`, `native/src/torture`, `native/src/mule`, `native/src/scratch`, the old local `native/src/raddbg/raddbg_main.c` entry point, and old RAD macOS bundle assets. `uishell` and the macOS shell bundle still build after deletion.

### Delete unused RAD debug-data compression helper

Result: succeeded. `native/src/third_party/rad_lzb_simple` was only referenced by deleted `raddump`/RAD debug-data tooling and docs, so it has been removed from the shell tree.

### Delete stranded linker application sources and BLAKE3

Result: succeeded. The unused linker application/debug-info implementation (`lnk*`, linker-local CodeView/PDB/RDI builders, thread-pool helpers, and linker base-extension files not included by the shell) was removed together with `native/src/third_party/blake3`. A later dependency check showed the remaining linker helper subset was only retained for deleted object/debug-info readers, so `native/src/linker`, `native/src/third_party/radsort`, and `native/src/third_party/martins_bitscan` have now also been removed.

### Delete stranded library/tool source directories

Result: succeeded. Exact include/reference checks showed `native/src/obj`, `native/src/llvm`, `native/src/strip_lib_debug`, and `native/src/msvc_crt` were not included by the shell unity build or active product build scripts, so they have been removed. `native/src/natvis` remains because the Windows build still references `native/src/natvis/base.natvis`.

### Delete inert debug parser/converter/runtime source trees

Result: succeeded. Dependency checks plus `native/build.sh meta uishell` showed that the shell product no longer includes or generates from the old debug parser/converter trees. The cleanup removed `native/src/dwarf`, `native/src/arch/dwarf`, `native/src/codeview`, `native/src/msf`, `native/src/pdb`, `native/src/minidump`, `native/src/rdi_from_*`, `native/src/rdi_make`, `native/src/lib_rdi_make`, and `native/src/third_party/sinfl`.

The pass also removed runtime implementation files that have shell stubs instead: `native/src/dbg_info/dbg_info.c`, `native/src/dbg_engine/dbg_engine_*.c`, `native/src/dbg_engine/dbg_engine_inc.c`, `native/src/demon`, `native/src/demon/demon_inc.*`, and the debugger-specific OS demon backend directories under `native/src/linux/demon`, `native/src/mac/demon`, and `native/src/win32/demon`.

Implication: cross-platform shell support now means the platform base/window/font/render layers remain for Windows, Linux, and macOS. The debugger OS backends are no longer part of this product tree.

## Cut Probes

These cuts were checked against the shell target and updated as the runtime stubs landed.

### Remove `stap/stap_parse`

Result: succeeded. Once the shell unity stopped including `demon_inc`/platform demon backends, and later stopped including the no-op demon stub too, the Linux debugger backend no longer constrained the shell build. `native/src/stap` has been deleted from the shell tree.

Implication: cross-platform shell support is preserved through platform/window/render/font layers, not by keeping debugger-specific Linux demon internals in the product unity.

### Remove `disasm/disasm_inc`

Result: succeeded. Once `dbg_engine_inc.c` was replaced by shell runtime stubs, no included shell source referenced `DASM_*` types or `dasm_*` helpers. `native/src/disasm`, `native/src/x64/disasm`, and `native/src/arm64/disasm` have been deleted.

Implication: Zydis and the ARM64 disassembler are no longer required by the shell product.

### Remove `dbg_engine/dbg_engine_inc`

Result: succeeded for the active shell unity. `native/src/uishell/uishell_main.c` now includes `dbg_engine_core.h` and `dbg_engine_user.h` directly. `dbg_engine_inc.h` and `dbg_engine_ctrl.h` have been deleted.

Implication: the debugger control layer types for live process memory, call stacks, and debug-control eval spaces are no longer part of the shell compile path. Core/user debug-engine types remain because shared RAD-shaped UI scaffolding still uses `D_Handle`, `D_EntityKind`, `D_Entity`, and a small set of `D_*`/`DI_*` compatibility stubs.

Update: the shell eval-space bridge no longer depends on `D_EvalSpaceKind_FirstUserDefined`, `d_ctrl_eval_space_*`, live process memory reads/writes, thread register reads/writes, call-stack register unwind reads, process async keys, process whole-range mapping, platform TLS conversion, or call-stack query/type hooks.

### Remove dead debug-engine metadata and runtime structs

Result: succeeded. `native/src/dbg_engine/dbg_engine.mdesk` no longer carries the old debugger command table, `D_CmdKind`, exception-code tables, or exception sub-code metadata. Regeneration leaves only developer toggles and `D_EntityKind` metadata in `native/src/dbg_engine/generated/dbg_engine.meta.*`.

Result: succeeded. `native/src/dbg_engine/dbg_engine_core.h` has been reduced to the handle and entity/list/array types still used by the shell compatibility path. Dead debugger runtime payloads such as `D_MsgID`, handle list/array helpers, breakpoint structs, target/path-map structs, trap/spoof/trap-net structs, TLS model fields, entity context storage, and `d_init` have been removed. Matching no-op shell stubs for stale handle-array, address translation, cached register, cached IP/SP, and thread-register write helpers have also been deleted.

Implication: the shell keeps the generic control-entity shape needed by inherited query/title/eval helpers, but no longer preserves the old debugger launch/breakpoint/trap/runtime type surface.

### Remove `eval_visualization/eval_visualization_inc`

Result: failed. `raddbg_core.h` and shell text expand hooks still reference `EV_View`, `EV_StringFlags`, `EV_Key`, `EV_Row`, `EV_BlockRangeList`, and `EV_ExpandRuleTable`.

Implication: eval visualization is still structural because query/table UI and shell text expansion are using `EV_*` types. We need either a shell-local subset or to drop those table/expand paths from shell.

### Remove executable/object-format readers

Result: succeeded. `native/src/uishell/uishell_main.c` no longer includes COFF, PE, ELF, Mach-O, or GNU readers, and the directories `native/src/coff`, `native/src/pe`, `native/src/elf`, `native/src/macho`, and `native/src/gnu` have been deleted. The small `uishell_debug_support.h` DW/EH compatibility shim and its ULEB128 helper were also removed, along with the now-dead `arch_reg_code_from_dw` declaration/implementation.

Implication: binary files are still supported as raw byte/hex views, but executable-format interpretation is no longer a product surface.

### Split evaluator from RDI/debug-info

Result: in progress. The evaluator is now the largest remaining debugger-shaped dependency cluster. It should not be deleted as a unit: part of it is the app/query/list machinery that preferences, command palette, file-open rows, tab commands, and config views still need; another part is the old debugger expression engine that evaluates against RDI debug info, registers, modules, TLS, and process memory.

First slice: `native/src/uishell/uishell_eval.*` now owns the shell command/view query name providers. The inherited `commands` and `views` `E_TYPE_*` hooks in `native/src/raddbg/raddbg_eval.c` are still present as compatibility adapters, but their child-name filtering now routes through shell-owned helpers. This is intentionally not a renderer rewrite; it moves ownership of active shell namespaces while keeping existing list/dialog behavior stable.

Second slice: config collection child gathering is now also shell-owned. `cfgs_slice` and `cfgs_query` remain inherited evaluator adapters, but their top-level config collection lookup, collection command lookup, child lookup, and fuzzy title filtering now route through `uishell_eval_cfg_*` helpers. Schema member access, config eval spaces, row IDs, editing, and writes are unchanged.

Third slice: standalone debugger query collections have been removed from the shell frame setup. The shell no longer registers `locals`, `registers`, `autos`, `control`, or debug-info table query roots such as `procedures`, `globals`, `thread_locals`, `constants`, `types`, and `source_files`; their `raddbg_eval.c` hooks have been deleted. Autocompletion's generic fallback now starts from `query:views`, with config/theme-specific completions still handled by the existing config branch. The now-stranded debug-info search item API and shell stub were removed as well.

Fourth slice: control-entity eval spaces have been removed. Schema evaluation is now config-only, `RD_EvalSpaceKind_MetaCtrlEntity`/`MetaUnattachedProcess`/`MetaCallStackTree` and their conversion helpers are gone, and hover/query validity checks no longer try to validate debugger control entities. The built-in `list` lens now keys by `E_Space` and reads through the eval space read hook instead of calling debugger process-memory reads, which also removed the last shell stub for `d_process_memory_read`.

Fifth slice: debugger control-entity UI/cache compatibility has been removed from the shell frame and widgets. The shell no longer carries control-entity rich tooltips, debugger-thread drop scaffolding in code slices, loaded-debug-info cache syncing, debug-info conversion event syncing, debugger handle fields in `RD_Regs`, or `D_Entity`/`D_Handle` shell stubs. `native/src/dbg_engine/dbg_engine.mdesk` now generates only developer toggles; the stale entity-kind metadata and unreferenced debug-engine core type header have been removed. The remaining `dbg_engine_user.h` surface is the generic `d_hash_*` helper naming used by config/keymap/vocabulary code.

Sixth slice: debug-info-derived code coloring has been removed. Syntax token coloring and inherited local/member/register/macro coloring remain, but identifier coloring no longer calls `di_match_from_string` or maps RDI procedure/global/TLS/type matches to `CodeSymbol`/`CodeType`. The color slots remain in theme metadata for compatibility with existing themes; they are no longer used by the shell coloring path.

Seventh slice: debug-info name/type resolution has been removed from the active evaluator. Type identifiers now resolve through built-in type names only, and the default/callable identifier resolution paths no longer include the RDI name-map match step. This removed the `DI_Match` API surface, `di_match_from_string`, `di_rdi_from_key`, `di_key_match`, and the `e_match_from_rdi_name_maps` helper from the shell build. RDI-backed local/member/type materialization still exists deeper in eval and remains a separate cut.

Eighth slice: scoped debugger identifier materialization has been removed from the active evaluator. The default/callable identifier paths no longer include local-variable or implicit-`this` member lookup, the RDI scope-to-local/member map builders are gone, and code coloring no longer consults local/member maps. Generic parent-expression member access over constructed shell types remains intact for config/file/property views.

Ninth slice: external RDI type keys have been removed from the shell evaluator. `E_TypeKeyKind_Ext`, `e_type_key_ext`, RDI-to-eval type/member kind conversion, RDI record/enum/function/alias/bitfield type materialization, `symbolof` debug-info resolution, dynamic vtable-derived type correction, and pointer-to-procedure/inline symbol display are gone. Built-in, constructed, register, lens, and shell expand-rule types remain.

Tenth slice: debug-info context plumbing has been removed from the shell evaluator. `E_DbgInfo`, debug-info arrays in `E_BaseCtx`, debug-info-backed module fields, RDI location-to-bytecode conversion, debug-constant-data spaces, RDI frame-base setup, and `di_init`/`di_async_tick` shell hooks are gone. The evaluator later moved onto local `E_BytecodeOp` bytecode ownership.

Eleventh slice: register/module/TLS evaluation context has been removed. `E_BaseCtx` no longer carries thread register/process spaces, thread architecture/unwind state, or a TLS conversion hook; `E_IRCtx` no longer carries a register-name map; `E_InterpretCtx` no longer carries register space/architecture, module base, or TLS base. Register identifier resolution and register-code coloring are gone. The interpreter still contains inherited register, frame-base, module, and TLS opcodes, but they fail explicitly instead of consulting debugger state. `MemRead` remains active for config, file, and hash-store spaces until the shell provider model replaces that path.

Twelfth slice: the fake module/IP base-context scaffolding has been removed. `E_Module`, `e_module_nil`, `thread_ip_vaddr`, `thread_ip_voff`, `modules`, `modules_count`, and `primary_module` are gone from the active evaluator. Pointer type construction now reads an explicit `E_BaseCtx.address_arch`; the shell frame initializes it to `Arch_CURRENT`, which matches app-state/native pointer semantics without pretending a debug module exists.

Thirteenth slice: more active shell query row production has moved into `native/src/uishell/uishell_eval.*`. The shell provider table now owns `query:themes`, and theme preset/file filtering no longer lives in `raddbg_eval.c`. Schema expansion row gathering for preferences/settings also moved to `uishell_eval_schema_children_from_cfg_and_schemas`; the inherited `E_TYPE_*` wrapper still adapts those shell rows back into the existing evaluator/list machinery.

Fourteenth slice: shell query-root registration has moved into `uishell_eval_register_query_macros`. `rd_frame` no longer constructs the command, tab-command, theme, view, top-level config, or config collection query roots inline. This moves the `query:recent_projects` registration path into shell-owned code while still using the inherited `cfgs_slice` adapter to render the rows.

Fifteenth slice: the simple command/theme/view `E_TYPE_*` adapters have moved out of `raddbg_eval.c` and into shell-owned hook names in `uishell_eval.c`. `raddbg_eval.c` now starts at schema/config hooks; command, tab-command, theme, and view lists still flow through the existing evaluator/list renderer, but their access and expansion callbacks are no longer RAD-named.

Sixteenth slice: debugger-specific stored watch and memory peek-type set hooks have been removed. The `watches` and `peek_types` `E_TYPE_*` declarations/implementations are gone, their type registrations are gone from frame setup, and the generic shell lister no longer special-cases their row IDs. The inherited `watch` view name remains only as the generic lister/property view surface used by query popups and settings; expressionless instances now default to `query:views`. The retained `environment` hook is unaffected.

Seventeenth slice: debugger type-view configuration has been removed from the shell product surface. Project settings no longer include the default STL/Unreal visualizer toggles, `rd_frame` no longer builds immediate `type_view` configs or inserts type-view auto-hooks, shell config query registration no longer carries stale debugger collection names, the type-view title-rendering special case is gone, and `raddbg_markup.h` no longer defines `raddbg_type_view` or default STL type-view records. The remaining `E_AutoHook*` internals are now producerless evaluator scaffolding and should be removed in a later evaluator-internal cut.

Eighteenth slice: debugger source path-map and legacy config migration scaffolding has been removed. `file_path_map` is no longer referenced in source, the path remap/possible-override helpers are gone, the stale file-path-map config row-title special case is gone, and `raddbg_legacy_config.*` has been deleted. Shell config load now always uses `cfg_node_ptr_list_from_string` with the current shell schema table instead of invoking RAD's pre-0.9.16 target/path-map migration parser.

Nineteenth slice: debugger-only RAD markup annotations have been removed from the shell product path. `raddbg_watch`, `raddbg_pin`, `raddbg_entry_point`, explicit debugger breakpoint add/remove markup, and virtual-address range annotations are gone from `raddbg_markup.h`. The code-slice no longer consumes line breakpoint/watch-pin config lists, no longer builds breakpoint/watch-pin margin glyphs, no longer parses inline `raddbg_pin(...)` source annotations, and no longer carries the now-empty line-extra annotation containers. Generic instrumentation markup remains: thread naming/coloring, `raddbg_log`, and local break helpers.

Twentieth slice: stale debugger register compatibility fields have been removed. `RD_RegSlot_UnwindCount`, `InlineDepth`, `Lines`, `DbgiKey`, `Voff`, `VaddrRange`, `VoffRange`, `PID`, and `NoRichTooltip` are gone, along with the corresponding `RD_Regs` fields and dev-menu display rows. The rich-tooltip path now keys only on whether a hover or drag/drop slot is active. The dead shell debug-control/tick hooks were also removed; they had already returned false and were no longer called.

Twenty-first slice: window-local query and autocompletion register snapshots now store `UIShell_Regs` instead of `RD_Regs`. `RD_WindowState.query_regs`, `autocomp_regs`, and floating query tasks no longer retain debugger compatibility packets. The live `RD_Regs` stack and the `rd_set_autocomp_regs` input macro remain as temporary adapters for inherited widget code.

Twenty-second slice: hover register snapshots now store `UIShell_Regs`. `RD_State.hover_regs` and `next_hover_regs` no longer retain debugger compatibility packets, the unused `rd_get_hover_regs` accessor is gone, and rich tooltip/dev-menu rendering consumes shell register snapshots. Drag/drop still stores `RD_Regs` and is adapted to `UIShell_Regs` only at tooltip display time.

Twenty-third slice: drag/drop register snapshots now store `UIShell_Regs`. `RD_State.drag_drop_regs` no longer retains a debugger compatibility packet, tab/panel drag-drop code consumes the shell snapshot fields directly, and the temporary tooltip-time conversion from `RD_Regs` was removed. The remaining `RD_Regs` surface is now the live register stack and APIs/macros built around it.

Twenty-fourth slice: popup-confirmed commands now snapshot directly into `UIShell_Regs`. The save-overwrite confirmation path no longer allocates an intermediate `RD_Regs` copy before pushing into popup command storage, and the now-unused `rd_regs_copy` heap helper is gone. The stack copy helper was later renamed to `uishell_regs_copy_contents`.

Twenty-fifth slice: the common command-emission macro was moved toward constructing shell register literals directly and pushing them through stored command insertion. Named command emissions no longer build temporary `RD_Regs` literals. At this point, the remaining `RD_APP_REGS_LIT_INIT_TOP` macro users were the live register-scope stack and autocompletion adapter.

Twenty-sixth slice: the autocompletion adapter now accepts the shell register packet and stores an arena-owned shell copy directly. `rd_set_autocomp_regs(...)` no longer builds a temporary `RD_Regs` literal, so at this point `RD_APP_REGS_LIT_INIT_TOP` was reserved for the live register-scope stack.

Twenty-seventh slice: direct command emissions now use `uishell_push_cmd_current(name)`, which snapshots the current live context into a `UIShell_Regs` literal before queue insertion. The old `rd_push_cmd(String8, RD_Regs *)` and `rd_cmd_list_push_new_from_rd_regs` adapters are gone, so the command queue input side no longer accepts `RD_Regs *`.

Twenty-eighth slice: the live register packet now has one concrete definition. `UIShell_Regs` moved to `raddbg_core.h`, and `RD_Regs` is now only a compatibility alias for that shell packet. At this point, the live stack APIs and node names still used `RD_Regs`/`RD_RegsNode`, but there was no longer a distinct debugger-shaped register struct for them to store.

Twenty-ninth slice: the live stack internals now use shell names for their storage and copy boundary. `RD_RegsNode` became `UIShell_RegsNode`, `rd_regs_copy_contents` became `uishell_regs_copy_contents`, and `rd_push_regs(...)` now expands from `UISHELL_REGS_LIT_INIT_TOP` directly instead of the removed `RD_APP_REGS_LIT_INIT_TOP` alias.

Thirtieth slice: the live stack push/pop/scope API now uses shell names. `rd_push_regs_`, `rd_push_regs`, `rd_pop_regs`, and `RD_RegsScope` became `uishell_push_regs_`, `uishell_push_regs`, `uishell_pop_regs`, and `UIShell_RegsScope`. At this point, the broad `rd_regs()` accessor remained as the main inherited register name still used throughout shared UI code.

Thirty-first slice: the RD-named register conversion helpers are gone. Stored snapshots now use `uishell_regs_copy` directly, queued command dispatch copies the already-shell packet into the live stack, and there is no longer a `uishell_regs_from_rd_regs`/`uishell_regs_into_rd_regs` adapter pair.

Thirty-second slice: the live register accessors now use shell names. Source call sites moved from `rd_regs()` and `rd_base_regs()` to `uishell_regs()` and `uishell_base_regs()`. At this point, the remaining `RD_Regs` name was just the compatibility type alias used by query/register-slot metadata.

Thirty-third slice: command and autocompletion packets no longer use the temporary command-register alias. `UIShell_Cmd.regs`, command list insertion, stored command replay, command emission macros, and autocompletion all take `UIShell_Regs *` directly.

Thirty-fourth slice: the `RD_Regs` compatibility alias is gone from source. The live stack node now stores `UIShell_Regs` directly, and source scans show no remaining `RD_Regs`, old command-register alias, `rd_regs()`, or `rd_base_regs()` references.

Thirty-fifth slice: the live/context register slot enum now uses shell names. `RD_RegSlot` became `UIShell_ContextRegSlot`, query completion fills slots through `uishell_regs_fill_slot_from_string`, and app/query slot conversion now returns `UIShell_ContextRegSlot`. Source scans show no remaining active `RD_RegSlot` or old slot-fill helper names.

Thirty-sixth slice: the shell unity no longer directly includes `x64/x64.*` or `arm64/arm64.*`. `Arch` enums still come from `base`, but the shell target no longer defines architecture-register metadata headers.

Thirty-seventh slice: the shell unity no longer includes `rdi/rdi_local.*`. A source scan showed no active shell references to the local RDI dump/string/path helpers or `rdi_parse`, and the build passes when `native/src/uishell/uishell_main.c` includes only `lib_rdi/rdi.h` and `lib_rdi/rdi.c`. At this point `lib_rdi` remained active only because `eval` still used RDI eval opcodes, type groups, conversion helpers, compatibility checks, and opcode control-bit tables as its internal bytecode vocabulary.

Thirty-eighth slice: the unused RDI register-code bridge has been removed from `arch`. `arch_reg_code_from_rdi` and the `arch/rdi` include hook were only connected to the now-dormant generated RDI register mapping tables; no shell code called them. With that bridge gone, `native/src/arch/rdi` and `native/src/rdi` were deleted from the shell product tree. At this point `lib_rdi` remained, but only as the evaluator opcode/type-group library.

Thirty-ninth slice: the top-level architecture register metadata directories are gone. The remaining guarded hooks to `X64_H`, `ARM64_H`, and Win32 x64 thread-context-to-register-block conversion were debugger register-block support, not shell platform/windowing support. Removing those hooks allowed deleting `native/src/x64`, `native/src/arm64`, and `native/src/win32/x64` while preserving the active Win32 base/window-manager shell layer.

Fortieth slice: evaluator bytecode ownership has moved out of RDI. `native/src/eval/eval_bytecode.*` now owns `E_BytecodeOp`, `E_TypeGroup`, conversion kinds, opcode control bits, conversion diagnostics, and compatibility checks. `eval_core`, `eval_ir`, `eval_interpret`, `eval_types`, and the remaining shell eval caller now use those local names. The shell unity no longer includes `lib_rdi/rdi.*`, active source scans show no RDI symbols, and `native/src/lib_rdi` has been deleted.

Thirty-sixth slice: command/query flag metadata now uses shell names at the shared boundary. `RD_QueryFlags`, `RD_CmdKindFlags`, and the `rd_*_from_uishell_*_flags` adapter helpers are gone from source. `UIShell_AppCmdInfo` stores `UIShell_QueryFlags` and `UIShell_CmdFlags` directly, and command filtering compares shell flags without remapping.

Thirty-seventh slice: app command info now uses shell names. `RD_AppCmdInfo` became `UIShell_AppCmdInfo`, and `rd_app_cmd_info_from_string` became `uishell_app_cmd_info_from_string`. Source scans show no remaining active `RD_AppCmdInfo` references.

The current source split is:

- `native/src/raddbg/raddbg_eval.c`: active shell config behavior still has inherited schema/config `E_TYPE_*` wrappers here. Command, view, theme, config-child, schema-expansion, and query-root registration now live in or delegate into `native/src/uishell/uishell_eval.*`; the remaining work is replacing the config evaluator/list adapter itself instead of continuing to route shell rows through debugger-shaped `E_Eval` hooks.
- `native/src/raddbg/raddbg_eval.c`: the inherited `environment` set hook remains intentionally retained. Original RAD used it for debugger target launch environment strings, but the shell should treat it as reusable editable config string-list scaffolding rather than debugger runtime behavior.
- `native/src/eval/eval_parse.c`: mostly reusable parsing/tokenization. RDI type-name lookup and primary-module architecture assumptions are gone; pointer type construction now uses the evaluator's explicit address architecture.
- `native/src/eval/eval_core.*`: mixed infrastructure. Generic expression/type/value/cache shapes are reusable in principle. Module arrays, instruction-pointer fields, thread register/process spaces, thread architecture/unwind state, TLS conversion, and register maps are gone.
- `native/src/eval/eval_types.*`: mixed. Basic scalar/array/struct/type formatting can inform the shell value model. RDI type construction and RDI member expansion are gone, but debug-flavored auto-hook/type-lens behavior still needs review.
- `native/src/eval/eval_ir.*`: heavily mixed. It builds local bytecode IR/op lists for memory/type evaluation. Register identifier resolution is gone. Shell provider lookup should bypass or replace most of this path rather than pretending app-state rows are debuggee expressions.
- `native/src/eval/eval_interpret.*`: still an inherited bytecode VM. It decodes local `E_BytecodeOp` bytecode and still supports memory reads through the selected shell eval space, but register, frame-base, module, and TLS opcodes fail explicitly. Debug constant data and RDI frame-base setup are gone.
- `native/src/eval_visualization/eval_visualization_core.*`: mixed UI machinery. Row keys, expansion state, windowed row lists, simple value formatting, and list/tree expansion are useful. RDI-derived pointer/procedure/inline symbol display is gone; remaining pointer/source/module display behavior still needs review.
- `native/src/uishell/uishell_views.c`: current shell text/binary views are shell-owned, but list-like dialogs and settings still depend on the inherited query/eval row machinery elsewhere.

The intended replacement is a shell provider layer:

```c
typedef struct UIShell_EvalProvider UIShell_EvalProvider;
struct UIShell_EvalProvider
{
  String8 namespace_name;
  UIShell_EvalResolveFunc *resolve;
  UIShell_EvalChildrenFunc *children;
  UIShell_EvalReadFunc *read;
  UIShell_EvalWriteFunc *write;
};
```

This provider layer should evaluate against shell/app state: commands, views, config, settings, recent projects/files, windows, panels, tabs, files, current selection, and app-provided overlay namespaces. It should not expose process memory, registers, modules, debug-info scopes, procedures, globals, TLS, or RDI parsed data.

Cut rule for this cluster: migrate active shell namespaces first, then remove debugger evaluator machinery by compiler/reference proof. Do not restore full watch-window behavior to fix a shell dialog, and do not hand-recreate list dialogs when the existing provider/list machinery can be narrowed.

## Third-Party Status

Currently active in the `uishell` build:

- `stb_sprintf`: core base formatting. Keep for now.
- `martins_hash`: base MD5/SHA helpers. Keep for now unless base hashing is rewritten.
- `xxHash`: base strings, font cache, eval, and eval visualization. Keep for now.

Removed:

- `rad_lzb_simple`: old RAD debug-data compression helper; removed after `raddump` and local RAD tooling targets were deleted.
- `blake3`: only used by stranded linker application/debug-info sources, which are no longer part of this shell product tree.
- `radsort`: only used by deleted linker/object helper code.
- `martins_bitscan`: only used by deleted linker/base bit-array helper code.
- `zydis`: x64 disassembler payload; removed after `disasm_inc` left the shell unity.
- `bn_arm64_disasm`: ARM64 disassembler payload; removed after `disasm_inc` left the shell unity.
- `sinfl`: only used by deleted DWARF compressed-section parsing.
- `stb_image`: the app icon, Kitty images and colour-emoji strikes now decode through `wh_image_decode` (#5114).

## Cut Order

1. The local `raddbg` product build target has been removed. Keep `~/dev/raddebugger` as the reference.
2. Split shell metadata/registers from `raddbg/generated/raddbg.meta.*`.
   - Done for active command info, command flags, default bindings, menus, schemas, vocabulary, binding-version remaps, fixed-tab policy, view listing, app register-slot lookup, and generated register initializer usage.
   - `RD_Regs`, `RD_AppRegSlot`, and `RD_RegSlot` are gone from source. Remaining register cleanup is now about inherited `rd_*` command/window/widget scaffolding names, not debugger-shaped register storage.
   - Remaining generated RAD metadata is the shared icon/code-color/theme/font/app-icon data.
3. Split or drop `app_ui_tables` from shell. Done for the active shell unity build.
   - The inactive local source has been removed; use the original RAD repository as reference if needed.
   - Do not reintroduce the generic watch/query table renderer into `UI_SHELL_APP` unless the shell product explicitly needs table-style config/query views.
4. Remove debugger runtime from shell initialization and frame code.
   - Done for the shell product path. `dmn_init`, the debugger wakeup hook, and `d_init` are no longer called by the shell entry point.
   - `dbg_engine_inc.*`, `dbg_engine_ctrl.h`, `dbg_info.c`, `native/src/demon`, `demon_inc.*`, and the debugger-specific OS demon backends have been deleted from the shell tree; shell stubs provide the remaining `D_*`/`DI_*` APIs used by shared UI scaffolding.
   - This enabled removing `disasm_inc`, `stap`, `zydis`, and `bn_arm64_disasm`.
5. Remove debug-info/object-format stack from shell.
   - Done for debug-info conversion/runtime pieces: `codeview`, `msf`, `pdb`, `minidump`, broad `dwarf`, `rdi_from_*`, `rdi_make`, and `lib_rdi_make` have been deleted.
   - Done for executable/object-format readers: `coff`, `pe`, `elf`, `macho`, and `gnu` have been deleted.
   - The temporary `native/src/uishell/uishell_debug_support.h` shim was removed once those readers left the unity.
6. Make shell own app icon/window bootstrap.
   - `stb_image` is gone: PNGs decode through `wh_image_decode` (#5114).
7. Reassess base-level third party.
   - `stb_sprintf`, `xxHash`, and `martins_hash` are small, core-level dependencies. Keep them until there is a specific reason to replace them.

## Build Gate

For this cut-down phase, the required gate is:

```sh
bash native/build.sh uishell
bash native/build.sh meta uishell                    # after editing .mdesk inputs
./build/uishell native/src/uishell/uishell_main.c   # should stay alive when opening a text file
bash native/build.sh bundle                         # macOS
```

On Windows, the equivalent gate is:

```bat
build uishell
```

There are no local RAD/debugger/tool product build targets. Do not restore them as regression gates; use the original RAD repository as the reference.
