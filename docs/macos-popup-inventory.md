# iFinder 弹窗调用点索引

按当前工作树静态扫描。行号指向调用处，函数名为最近的函数声明。共用入口可能对应多种场景。静默任务不会出卡。

## 居中对话框（41）

| 位置 | 函数 | 调用 |
|---|---|---|
| [address_cmd.rs:110](../crates/rf-app/src/address_cmd.rs#L110) | finish_address_text | `crate::prompt::show` |
| [archive_view.rs:225](../crates/rf-app/src/archive_view.rs#L225) | ask_password | `crate::prompt::show_secret` |
| [converter.rs:225](../crates/rf-app/src/converter.rs#L225) | request_convert | `crate::prompt::show` |
| [ctx_menu.rs:975](../crates/rf-app/src/ctx_menu.rs#L975) | create_archive_dialog | `crate::prompt::show_with` |
| [ctx_menu.rs:1001](../crates/rf-app/src/ctx_menu.rs#L1001) | archive_password | `crate::prompt::show_secret` |
| [editor.rs:281](../crates/rf-app/src/editor.rs#L281) | jump | `prompt::show` |
| [editor.rs:324](../crates/rf-app/src/editor.rs#L324) | transform | `prompt::show` |
| [folder_view.rs:4822](../crates/rf-app/src/folder_view.rs#L4822) | render_home | `crate::prompt::show` |
| [git_ui.rs:93](../crates/rf-app/src/git_ui.rs#L93) | commit_dialog | `prompt::show` |
| [git_ui.rs:137](../crates/rf-app/src/git_ui.rs#L137) | connect_dialog | `prompt::show` |
| [git_ui.rs:185](../crates/rf-app/src/git_ui.rs#L185) | clone_dialog | `prompt::show` |
| [git_ui.rs:281](../crates/rf-app/src/git_ui.rs#L281) | checkout | `prompt::show` |
| [git_ui.rs:315](../crates/rf-app/src/git_ui.rs#L315) | delete_branch_dialog | `prompt::show` |
| [git_ui.rs:346](../crates/rf-app/src/git_ui.rs#L346) | error_dialog | `prompt::show` |
| [git_ui.rs:350](../crates/rf-app/src/git_ui.rs#L350) | new_branch_dialog | `prompt::show` |
| [installer_mac.rs:283](../crates/rf-app/src/installer_mac.rs#L283) | show_update | `crate::prompt::show_update` |
| [installer_mac.rs:293](../crates/rf-app/src/installer_mac.rs#L293) | show_update | `crate::prompt::show_update` |
| [lib.rs:224](../crates/rf-app/src/lib.rs#L224) | mac_onboarding | `crate::prompt::show_check` |
| [ops.rs:270](../crates/rf-app/src/ops.rs#L270) | rotate_selection | `crate::prompt::show` |
| [ops.rs:412](../crates/rf-app/src/ops.rs#L412) | delete_paths | `crate::prompt::show` |
| [ops.rs:447](../crates/rf-app/src/ops.rs#L447) | delete_paths | `crate::prompt::show` |
| [ops.rs:559](../crates/rf-app/src/ops.rs#L559) | flatten_folder | `crate::prompt::show` |
| [ops.rs:638](../crates/rf-app/src/ops.rs#L638) | commit_rename | `crate::prompt::notice` |
| [ops.rs:670](../crates/rf-app/src/ops.rs#L670) | commit_rename | `Some` |
| [ops.rs:694](../crates/rf-app/src/ops.rs#L694) | commit_rename | `let _ = handle.update` |
| [ops.rs:987](../crates/rf-app/src/ops.rs#L987) | open_selection_in | `crate::prompt::show` |
| [recycle_view.rs:179](../crates/rf-app/src/recycle_view.rs#L179) | empty_bin | `crate::prompt::show` |
| [recycle_view.rs:219](../crates/rf-app/src/recycle_view.rs#L219) | delete_selected | `crate::prompt::show` |
| [settings_view.rs:1346](../crates/rf-app/src/settings_view.rs#L1346) | accent_card | `crate::prompt::show` |
| [settings_view.rs:2410](../crates/rf-app/src/settings_view.rs#L2410) | tags | `crate::prompt::show` |
| [settings_view.rs:2455](../crates/rf-app/src/settings_view.rs#L2455) | tag_name_dialog | `crate::prompt::show` |
| [settings_view.rs:2691](../crates/rf-app/src/settings_view.rs#L2691) | look | `crate::prompt::show` |
| [status_center.rs:966](../crates/rf-app/src/status_center.rs#L966) | ask_resume | `crate::prompt::show` |
| [status_center.rs:1062](../crates/rf-app/src/status_center.rs#L1062) | archive_job_dialog | `crate::prompt::show_progress` |
| [status_center.rs:1131](../crates/rf-app/src/status_center.rs#L1131) | extract_dialog | `crate::prompt::show_checks` |
| [workspace.rs:1152](../crates/rf-app/src/workspace.rs#L1152) | open_editor | `Err` |
| [workspace.rs:1207](../crates/rf-app/src/workspace.rs#L1207) | protect | `prompt::show` |
| [workspace.rs:1453](../crates/rf-app/src/workspace.rs#L1453) | save_named_session | `crate::prompt::show` |
| [workspace.rs:2066](../crates/rf-app/src/workspace.rs#L2066) | go_to_folder | `crate::prompt::show` |
| [workspace.rs:2669](../crates/rf-app/src/workspace.rs#L2669) | sidebar_menu_at | `crate::prompt::show` |
| [workspace.rs:2751](../crates/rf-app/src/workspace.rs#L2751) | rename_place | `crate::prompt::show` |

## 任务来源及静默例外（29）

| 位置 | 函数 | 调用 |
|---|---|---|
| [archive_view.rs:146](../crates/rf-app/src/archive_view.rs#L146) | add_into_inner | `crate::status_center::start` |
| [archive_view.rs:165](../crates/rf-app/src/archive_view.rs#L165) | rename_inside | `crate::status_center::start` |
| [archive_view.rs:180](../crates/rf-app/src/archive_view.rs#L180) | mkdir_inside | `crate::status_center::start` |
| [archive_view.rs:208](../crates/rf-app/src/archive_view.rs#L208) | delete_inside | `crate::status_center::start` |
| [archive_view.rs:416](../crates/rf-app/src/archive_view.rs#L416) | open_items | `crate::status_center::start` |
| [archive_view.rs:446](../crates/rf-app/src/archive_view.rs#L446) | copy_items | `crate::status_center::start` |
| [converter.rs:248](../crates/rf-app/src/converter.rs#L248) | start_download_and_convert | `crate::status_center::start` |
| [converter.rs:266](../crates/rf-app/src/converter.rs#L266) | start_convert | `crate::status_center::start` |
| [ctx_menu.rs:393](../crates/rf-app/src/ctx_menu.rs#L393) | items_menu | `crate::status_center::start_with` |
| [git_ui.rs:62](../crates/rf-app/src/git_ui.rs#L62) | run_op | `crate::status_center::start_with` |
| [git_ui.rs:82](../crates/rf-app/src/git_ui.rs#L82) | commit_dialog | `crate::status_center::start_with` |
| [git_ui.rs:114](../crates/rf-app/src/git_ui.rs#L114) | connect_dialog | `crate::status_center::start_with` |
| [git_ui.rs:150](../crates/rf-app/src/git_ui.rs#L150) | init_repo | `crate::status_center::start_with` |
| [git_ui.rs:170](../crates/rf-app/src/git_ui.rs#L170) | clone_dialog | `crate::status_center::start_with` |
| [ops.rs:566](../crates/rf-app/src/ops.rs#L566) | flatten_folder | `crate::status_center::start` |
| [ops.rs:878](../crates/rf-app/src/ops.rs#L878) | drop_into | `crate::status_center::start_quiet` |
| [status_center.rs:567](../crates/rf-app/src/status_center.rs#L567) | start_with | `start_with_id` |
| [status_center.rs:876](../crates/rf-app/src/status_center.rs#L876) | transfer_inner | `let id = start_with_id` |
| [status_center.rs:997](../crates/rf-app/src/status_center.rs#L997) | resume_job | `start` |
| [status_center.rs:1333](../crates/rf-app/src/status_center.rs#L1333) | extract_now | `let id = start_with_id` |
| [status_center.rs:1339](../crates/rf-app/src/status_center.rs#L1339) | compress_opts | `let id = start_with_id` |
| [status_center.rs:1369](../crates/rf-app/src/status_center.rs#L1369) | delete_ex | `let id = start_with_id` |
| [undo.rs:190](../crates/rf-app/src/undo.rs#L190) | undo_op | `crate::status_center::start` |
| [undo.rs:199](../crates/rf-app/src/undo.rs#L199) | undo_op | `crate::status_center::start` |
| [undo.rs:208](../crates/rf-app/src/undo.rs#L208) | undo_op | `crate::status_center::start` |
| [undo.rs:217](../crates/rf-app/src/undo.rs#L217) | undo_op | `crate::status_center::start` |
| [undo.rs:234](../crates/rf-app/src/undo.rs#L234) | redo | `crate::status_center::start` |
| [undo.rs:255](../crates/rf-app/src/undo.rs#L255) | redo | `crate::status_center::start` |
| [workspace.rs:2094](../crates/rf-app/src/workspace.rs#L2094) | eject_volume | `crate::status_center::start_quiet` |

## 独立界面和渲染入口（8）

| 位置 | 函数 | 调用 |
|---|---|---|
| [status_center.rs:412](../crates/rf-app/src/status_center.rs#L412) | choose_each | `cx.defer` |
| [status_center.rs:638](../crates/rf-app/src/status_center.rs#L638) | start_with_quiet | `return match unsafe { ifinder_copy_conflict` |
| [status_center.rs:735](../crates/rf-app/src/status_center.rs#L735) | start_with_quiet | `crate::conflict_dialog::show_shared` |
| [workspace.rs:4629](../crates/rf-app/src/workspace.rs#L4629) | render | `let cards = crate::transfer_view::cards` |
| [workspace.rs:4754](../crates/rf-app/src/workspace.rs#L4754) | render | `.id` |
| [workspace.rs:5088](../crates/rf-app/src/workspace.rs#L5088) | render | `.children` |
| [workspace.rs:5090](../crates/rf-app/src/workspace.rs#L5090) | render | `.children` |
| [workspace.rs:5096](../crates/rf-app/src/workspace.rs#L5096) | render | `.children` |
