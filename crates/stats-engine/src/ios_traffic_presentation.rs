//! Read-only presentation of a traffic window already admitted by the iOS
//! owner. No PacketTunnel transport, session proof, clock, or subscription
//! lives here. The caller alone can advance its cursor after publication.

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IosTrafficChartPoint {
    pub sequence: u64,
    pub monotonic_ms: u64,
    pub observed_at_ms: u64,
    pub total_upload: u64,
    pub total_download: u64,
    // The last sample's count is published at the top level, not per point.
    #[serde(skip_serializing)]
    pub active_connections: u32,
    pub reprime: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IosTrafficChartWindow {
    pub generation: u64,
    pub source_epoch: String,
    pub now_monotonic_ms: u64,
    pub samples: Vec<IosTrafficChartPoint>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IosTrafficChartUpdate {
    pub traffic_history: IosTrafficChartWindow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_connections: Option<u32>,
}

impl IosTrafficChartUpdate {
    /// Compose the existing renderer receipt and propose the next cursor
    /// sequence. A matching empty window retains the prior sequence; a new
    /// epoch with no points starts at zero. No timestamp or delta is invented.
    #[must_use]
    pub fn project(
        generation: u64,
        source_epoch: String,
        now_monotonic_ms: u64,
        samples: Vec<IosTrafficChartPoint>,
        after: Option<(&str, u64)>,
    ) -> (Self, u64) {
        let last = samples.last();
        let active_connections = last.map(|sample| sample.active_connections);
        let sequence = last.map(|sample| sample.sequence).unwrap_or_else(|| {
            after
                .filter(|(epoch, _)| *epoch == source_epoch)
                .map_or(0, |(_, sequence)| sequence)
        });
        (
            Self {
                traffic_history: IosTrafficChartWindow {
                    generation,
                    source_epoch,
                    now_monotonic_ms,
                    samples,
                },
                active_connections,
            },
            sequence,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, to_value};

    fn point(sequence: u64, active_connections: u32, reprime: bool) -> IosTrafficChartPoint {
        IosTrafficChartPoint {
            sequence,
            monotonic_ms: sequence + 20,
            observed_at_ms: sequence + 1000,
            total_upload: u64::MAX - sequence,
            total_download: sequence + 123,
            active_connections,
            reprime,
        }
    }

    #[test]
    fn mixed_points_keep_existing_wire_keys_order_values_and_last_zero_count() {
        let (update, sequence) = IosTrafficChartUpdate::project(
            13,
            "epoch-a".to_owned(),
            60,
            vec![point(3, 19, true), point(4, 0, false)],
            Some(("epoch-a", 2)),
        );
        assert_eq!(sequence, 4);
        assert_eq!(
            to_value(&update).unwrap(),
            json!({
                "trafficHistory": {
                    "generation": 13,
                    "sourceEpoch": "epoch-a",
                    "nowMonotonicMs": 60,
                    "samples": [
                        {"sequence":3,"monotonicMs":23,"observedAtMs":1003,
                         "totalUpload":u64::MAX-3,"totalDownload":126,"reprime":true},
                        {"sequence":4,"monotonicMs":24,"observedAtMs":1004,
                         "totalUpload":u64::MAX-4,"totalDownload":127,"reprime":false}
                    ]
                },
                "activeConnections": 0
            })
        );
        // Compare literal bytes too, including field sequence and uint64
        // output above JavaScript's exactly representable integer range.
        assert_eq!(
            serde_json::to_string(&update).unwrap(),
            r#"{"trafficHistory":{"generation":13,"sourceEpoch":"epoch-a","nowMonotonicMs":60,"samples":[{"sequence":3,"monotonicMs":23,"observedAtMs":1003,"totalUpload":18446744073709551612,"totalDownload":126,"reprime":true},{"sequence":4,"monotonicMs":24,"observedAtMs":1004,"totalUpload":18446744073709551611,"totalDownload":127,"reprime":false}]},"activeConnections":0}"#
        );
    }

    #[test]
    fn empty_same_epoch_keeps_cursor_and_omits_active_count() {
        let (update, sequence) = IosTrafficChartUpdate::project(
            13,
            "epoch-a".to_owned(),
            120,
            vec![],
            Some(("epoch-a", u64::MAX)),
        );
        assert_eq!(sequence, u64::MAX);
        assert_eq!(
            serde_json::to_string(&update).unwrap(),
            r#"{"trafficHistory":{"generation":13,"sourceEpoch":"epoch-a","nowMonotonicMs":120,"samples":[]}}"#
        );
    }

    #[test]
    fn empty_new_epoch_or_missing_cursor_uses_zero_with_no_fake_point() {
        for after in [Some(("old-epoch", 87)), None] {
            let (update, sequence) =
                IosTrafficChartUpdate::project(14, "new-epoch".to_owned(), 4, vec![], after);
            assert_eq!(sequence, 0);
            assert_eq!(update.traffic_history.source_epoch, "new-epoch");
            assert!(update.traffic_history.samples.is_empty());
            assert_eq!(update.active_connections, None);
        }
    }

    #[test]
    fn first_point_of_new_epoch_uses_source_cursor_even_if_sequence_restarts() {
        let (update, sequence) = IosTrafficChartUpdate::project(
            2,
            "new-epoch".to_owned(),
            50,
            vec![point(1, 2, true)],
            Some(("old-epoch", 514)),
        );
        assert_eq!(sequence, 1);
        assert_eq!(update.active_connections, Some(2));
        assert!(update.traffic_history.samples[0].reprime);
    }
}
