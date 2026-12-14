use crate::ip_risk::IpRisk;

/// 徽章的输入：这一轮有没有查到结果、查失败过、还是正在查（纯 Rust、与 UI 渲染框架解耦）。
#[derive(Debug, Default)]
pub struct EgressRiskView<'a> {
    pub risk: Option<&'a IpRisk>,
    #[allow(dead_code)]
    pub failed: bool,
    pub checking: bool,
}

/// 徽章该显示哪一份结果。规则：出口结果优先，但只有它真的存在才算它 ——
/// 出口查询失败时 `egress_owner` 也会被写成这颗节点，从而保留已查到的服务器归属而不被误吞。
pub fn display_risk<'a>(
    node_id: Option<&str>,
    egress_owner: Option<&str>,
    egress: Option<&'a IpRisk>,
    front_owner: Option<&str>,
    front: Option<&'a IpRisk>,
) -> Option<&'a IpRisk> {
    let id = node_id?;
    let egress = if egress_owner == Some(id) {
        egress
    } else {
        None
    };
    let front = if front_owner == Some(id) { front } else { None };
    egress.or(front)
}

/// 判断前端节点服务器归属结果是否归属于指定节点（自动跟随记在 `auto_for`，手动点击记在 `target`）。
pub fn front_risk_belongs_to(node_id: &str, auto_for: Option<&str>, target: Option<&str>) -> bool {
    auto_for == Some(node_id) || target == Some(node_id)
}

/// 当前 IP 风险查询状态快照（用于零 UI 依赖地投影节点/出口徽章状态）。
#[derive(Debug, Clone, Copy)]
pub struct IpRiskSnapshot<'a> {
    pub egress_owner: Option<&'a str>,
    pub egress: Option<&'a IpRisk>,
    pub auto_for: Option<&'a str>,
    pub target: Option<&'a str>,
    pub front: Option<&'a IpRisk>,
    pub failed_for: Option<&'a str>,
    pub busy: bool,
}

/// 控制台原节点服务器归属视图解析（严格隔离，绝不混入落地出口结果）。
pub fn resolve_node_risk_view<'a>(
    selected_or_running_id: Option<&str>,
    snap: IpRiskSnapshot<'a>,
) -> EgressRiskView<'a> {
    let front_owner =
        selected_or_running_id.filter(|id| front_risk_belongs_to(id, snap.auto_for, snap.target));
    let risk = front_owner.and(snap.front);
    let failed = selected_or_running_id.is_some() && snap.failed_for == selected_or_running_id;
    EgressRiskView {
        risk,
        failed,
        checking: snap.busy && !failed,
    }
}

/// 运行中节点出口/归属联合视图解析。
#[allow(dead_code)]
pub fn resolve_egress_risk_view<'a>(
    running_node_id: Option<&str>,
    snap: IpRiskSnapshot<'a>,
) -> EgressRiskView<'a> {
    let front_owner =
        running_node_id.filter(|id| front_risk_belongs_to(id, snap.auto_for, snap.target));
    let risk = display_risk(
        running_node_id,
        snap.egress_owner,
        snap.egress,
        front_owner,
        snap.front,
    );
    let failed = running_node_id.is_some() && snap.failed_for == running_node_id;
    EgressRiskView {
        risk,
        failed,
        checking: snap.busy && !failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_risk(ip: &str) -> IpRisk {
        IpRisk {
            ip: ip.into(),
            hostname: ip.into(),
            country: "JP".into(),
            org: "Example ISP".into(),
            datacenter: true,
            public_proxy: false,
            verdict: "机房 IP".into(),
        }
    }

    #[test]
    fn isolated_node_risk_ignores_other_node_or_egress() {
        let active_front = sample_risk("1.1.1.1");
        let view = resolve_node_risk_view(
            Some("node-a"),
            IpRiskSnapshot {
                egress_owner: None,
                egress: None,
                auto_for: Some("node-b"),
                target: None,
                front: Some(&active_front),
                failed_for: None,
                busy: false,
            },
        );
        assert!(view.risk.is_none());

        let owned = resolve_node_risk_view(
            Some("node-a"),
            IpRiskSnapshot {
                egress_owner: None,
                egress: None,
                auto_for: Some("node-a"),
                target: None,
                front: Some(&active_front),
                failed_for: None,
                busy: false,
            },
        );
        assert_eq!(owned.risk.map(|r| r.ip.as_str()), Some("1.1.1.1"));
    }

    #[test]
    fn egress_falls_back_to_front_when_egress_lookup_missing() {
        let front = sample_risk("2.2.2.2");
        let view = resolve_egress_risk_view(
            Some("node-a"),
            IpRiskSnapshot {
                egress_owner: Some("node-a"),
                egress: None,
                auto_for: Some("node-a"),
                target: None,
                front: Some(&front),
                failed_for: None,
                busy: false,
            },
        );
        assert_eq!(view.risk.map(|r| r.ip.as_str()), Some("2.2.2.2"));
    }
}
