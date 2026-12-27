//! Read-only metrics from this Ferry node's existing authenticated NATS client.
use super::*;

pub async fn overview(State(s): State<AppState>, _: Admin) -> Result<Json<Value>> {
    let Some(cluster) = &s.cluster else {
        return Ok(Json(
            json!({"configured":false,"connected":false,"sampled_at":db::now()}),
        ));
    };
    Ok(Json(cluster.transport_overview(&s.instance_id).await))
}
