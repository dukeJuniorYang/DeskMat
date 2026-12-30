#[allow(warnings)]
mod bindings;

use bindings::deskmat::bridge_spike::bridge::{self, Choice, Level, Note, Perms};
use bindings::exports::deskmat::bridge_spike::probe::Guest;

/// 类型桥接探针 guest：每个 trigger 函数先经 `bridge` 导入把同值回传宿主录制，
/// 再把该值作为返回值交还宿主，供两侧对照断言无损往返。
struct Component;

impl Guest for Component {
    fn probe_string() -> String {
        let value = "你好DeskMat";
        bridge::record_string(value);
        value.to_string()
    }

    fn probe_list() -> Vec<String> {
        let items = vec!["你好".to_string(), "DeskMat".to_string()];
        bridge::record_list(&items);
        items
    }

    fn probe_note() -> Note {
        let note = Note {
            title: "标题".to_string(),
            body: "正文".to_string(),
        };
        bridge::record_note(&note);
        note
    }

    fn probe_choice() -> Choice {
        let choice = Choice::Text("你好".to_string());
        bridge::record_choice(&choice);
        choice
    }

    fn probe_option() -> Option<String> {
        let opt = Some("你好".to_string());
        bridge::record_option(opt.as_deref());
        opt
    }

    fn probe_level() -> Level {
        let level = Level::No;
        bridge::record_level(level);
        level
    }

    fn probe_perms() -> Perms {
        let perms = Perms::READ | Perms::WRITE;
        bridge::record_perms(perms);
        perms
    }

    fn probe_result() -> Result<String, String> {
        let res: Result<String, String> = Ok("你好".to_string());
        bridge::record_result(res.as_ref().map(|x| x.as_str()).map_err(|e| e.as_str()));
        res
    }
}

bindings::export!(Component with_types_in bindings);
