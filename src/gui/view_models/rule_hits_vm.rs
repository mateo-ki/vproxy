use crate::db::telemetry::RuleHitRow;
use std::collections::{HashMap, VecDeque};

/// 分流规则命中的最近连接样本（用于命中记录展开排查，与 UI 渲染框架解耦）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleHitDetail {
    pub time_str: String,
    pub host: String,
    pub destination: String,
    pub process: String,
    pub network: String,
    pub hits: u32,
}

/// 按 `(rule, target)` 归档一条最近连接命中：同目标/目的/进程/协议自动合并累计次数并将最新时间置顶（每组最多保留 25 个唯一目标）。
pub fn record_rule_hit_detail(
    details: &mut HashMap<(String, String), VecDeque<RuleHitDetail>>,
    key: (String, String),
    mut detail: RuleHitDetail,
) {
    if details.len() >= 300 && !details.contains_key(&key) {
        return;
    }
    let added_hits = detail.hits.max(1);
    let bucket = details.entry(key).or_default();
    if let Some(pos) = bucket.iter().position(|d| {
        d.host == detail.host
            && d.destination == detail.destination
            && d.process == detail.process
            && d.network == detail.network
    }) {
        if let Some(mut existing) = bucket.remove(pos) {
            existing.time_str = detail.time_str;
            existing.hits = existing.hits.max(1).saturating_add(added_hits);
            bucket.push_front(existing);
        }
        return;
    }
    if bucket.len() >= 25 {
        bucket.pop_back();
    }
    detail.hits = added_hits;
    bucket.push_front(detail);
}

/// 格式化规则命中行右侧摘要徽章：区分「不重复目标数」与「本轮合并连接总次数」。
pub fn format_rule_hit_badge(detail_count: usize, session_hits: u32) -> String {
    if session_hits > detail_count as u32 {
        format!("(本轮 {detail_count} 个目标 · 共 {session_hits} 次)")
    } else {
        format!("(本轮 {detail_count} 条明细)")
    }
}

/// 判断一条今日命中汇总记录是否满足策略组筛选与关键词检索。
pub fn rule_hit_matches_filter(row: &RuleHitRow, group_filter: &str, keyword: &str) -> bool {
    let group_ok = match group_filter {
        "all" => true,
        "MATCH" => {
            row.rule.to_ascii_uppercase().starts_with("MATCH")
                || row.rule.to_ascii_uppercase().starts_with("FINAL")
        }
        other => row.target.eq_ignore_ascii_case(other),
    };
    if !group_ok {
        return false;
    }
    let kw = keyword.trim().to_ascii_lowercase();
    kw.is_empty()
        || row.rule.to_ascii_lowercase().contains(&kw)
        || row.target.to_ascii_lowercase().contains(&kw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_rule_hits_merge_count_and_bubble_latest_timestamp() {
        let mut details = HashMap::new();
        let key = (
            "DOMAIN-KEYWORD(google,PROXY)".to_string(),
            "PROXY > 韩国-19".to_string(),
        );
        let mk = |time: &str, host: &str| RuleHitDetail {
            time_str: time.into(),
            host: host.into(),
            destination: format!("{host}:443"),
            process: String::new(),
            network: "TCP".into(),
            hits: 1,
        };

        record_rule_hit_detail(&mut details, key.clone(), mk("05:54:15", "www.google.com"));
        record_rule_hit_detail(
            &mut details,
            key.clone(),
            mk("05:54:38", "aicode.googleapis.com"),
        );
        record_rule_hit_detail(&mut details, key.clone(), mk("05:55:44", "www.google.com"));
        record_rule_hit_detail(&mut details, key.clone(), mk("05:56:01", "www.google.com"));

        let bucket = details.get(&key).unwrap();
        assert_eq!(bucket.len(), 2);
        assert_eq!(bucket[0].host, "www.google.com");
        assert_eq!(bucket[0].time_str, "05:56:01");
        assert_eq!(bucket[0].hits, 3);
        assert_eq!(bucket[1].host, "aicode.googleapis.com");
        assert_eq!(bucket[1].hits, 1);

        assert_eq!(
            format_rule_hit_badge(bucket.len(), 4),
            "(本轮 2 个目标 · 共 4 次)"
        );
        assert_eq!(format_rule_hit_badge(2, 2), "(本轮 2 条明细)");
    }

    #[test]
    fn rule_hit_filter_matches_group_and_keyword() {
        let row = RuleHitRow {
            rule: "DOMAIN-SUFFIX(google.com)".into(),
            target: "PROXY".into(),
            hits: 12,
            last_at: None,
        };
        assert!(rule_hit_matches_filter(&row, "all", ""));
        assert!(rule_hit_matches_filter(&row, "proxy", "GOOGLE"));
        assert!(!rule_hit_matches_filter(&row, "DIRECT", "google"));
        assert!(!rule_hit_matches_filter(&row, "MATCH", ""));

        let fallback = RuleHitRow {
            rule: "MATCH".into(),
            target: "PROXY".into(),
            hits: 3,
            last_at: None,
        };
        assert!(rule_hit_matches_filter(&fallback, "MATCH", ""));
    }
}
