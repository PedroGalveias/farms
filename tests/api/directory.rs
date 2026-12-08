use crate::helpers::{
    insert_test_farm, link_farm_category, link_farm_product, seed_test_taxonomy, spawn_app,
};
use actix_web::http::StatusCode;
use farms::configuration::IdempotencyEngine;

async fn farms_array(response: reqwest::Response) -> Vec<serde_json::Value> {
    let body: serde_json::Value = response.json().await.unwrap();
    body["farms"].as_array().unwrap().clone()
}

/// Move a seeded farm to known coordinates (the fixtures insert at 8.5, 47.4).
async fn set_coords(app: &crate::helpers::TestApp, farm: uuid::Uuid, lng: f64, lat: f64) {
    sqlx::query!(
        "UPDATE farms SET coordinates = POINT($1, $2) WHERE id = $3",
        lng,
        lat,
        farm,
    )
    .execute(&app.db_pool)
    .await
    .unwrap();
}

/// Set a farm's canton (fixtures default to ZH).
async fn set_canton(app: &crate::helpers::TestApp, farm: uuid::Uuid, canton: &str) {
    sqlx::query!("UPDATE farms SET canton = $1 WHERE id = $2", canton, farm)
        .execute(&app.db_pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn filters_by_canton() {
    let app = spawn_app(IdempotencyEngine::None).await;
    let zh = insert_test_farm(&app.db_pool, "Zurich Farm").await;
    let be = insert_test_farm(&app.db_pool, "Bern Farm").await;
    set_canton(&app, be, "BE").await;

    let response = app
        .api_client
        .get(format!("{}/farms?canton=BE", app.address))
        .send()
        .await
        .unwrap();
    let farms = farms_array(response).await;
    assert_eq!(1, farms.len());
    assert_eq!(be.to_string(), farms[0]["id"].as_str().unwrap());
    assert_ne!(zh.to_string(), farms[0]["id"].as_str().unwrap());
}

#[tokio::test]
async fn free_text_q_matches_name_and_product() {
    let app = spawn_app(IdempotencyEngine::None).await;
    let taxonomy = seed_test_taxonomy(&app.db_pool).await;

    let by_name = insert_test_farm(&app.db_pool, "Zaugg Beerenhof").await;
    let by_product = insert_test_farm(&app.db_pool, "Nondescript Farm").await;
    link_farm_product(&app.db_pool, by_product, taxonomy.strawberries_id).await;
    let _unrelated = insert_test_farm(&app.db_pool, "Unrelated").await;

    // Matches the farm name.
    let named = farms_array(
        app.api_client
            .get(format!("{}/farms?q=beerenhof", app.address))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(1, named.len());
    assert_eq!(by_name.to_string(), named[0]["id"].as_str().unwrap());

    // Matches a product name (Strawberries) on a farm whose name doesn't.
    let by_prod = farms_array(
        app.api_client
            .get(format!("{}/farms?q=strawber", app.address))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(1, by_prod.len());
    assert_eq!(by_product.to_string(), by_prod[0]["id"].as_str().unwrap());

    // Matches the German product name too (Erdbeeren) — name_en is optional,
    // so free-text must also search the always-present canonical German name.
    let by_de = farms_array(
        app.api_client
            .get(format!("{}/farms?q=erdbeer", app.address))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(1, by_de.len());
    assert_eq!(by_product.to_string(), by_de[0]["id"].as_str().unwrap());
}

#[tokio::test]
async fn nearest_sort_orders_by_distance_and_reports_km() {
    let app = spawn_app(IdempotencyEngine::None).await;

    // Bern ~ (7.44, 46.95); Zurich ~ (8.54, 47.37). Query from near Bern.
    let bern = insert_test_farm(&app.db_pool, "Bern Farm").await;
    set_coords(&app, bern, 7.44, 46.95).await;
    let zurich = insert_test_farm(&app.db_pool, "Zurich Farm").await;
    set_coords(&app, zurich, 8.54, 47.37).await;

    let response = app
        .api_client
        .get(format!(
            "{}/farms?lat=46.95&lng=7.45&sort=nearest",
            app.address
        ))
        .send()
        .await
        .unwrap();
    let farms = farms_array(response).await;
    assert_eq!(2, farms.len());
    assert_eq!(
        bern.to_string(),
        farms[0]["id"].as_str().unwrap(),
        "nearest farm should come first"
    );
    // Distance is reported and Bern is essentially at the query point.
    let d0 = farms[0]["distance_km"].as_f64().unwrap();
    let d1 = farms[1]["distance_km"].as_f64().unwrap();
    assert!(d0 < 5.0, "Bern within 5km, got {d0}");
    assert!(d1 > d0, "Zurich should be farther than Bern");
}

#[tokio::test]
async fn radius_filters_out_distant_farms() {
    let app = spawn_app(IdempotencyEngine::None).await;

    let bern = insert_test_farm(&app.db_pool, "Bern Farm").await;
    set_coords(&app, bern, 7.44, 46.95).await;
    let zurich = insert_test_farm(&app.db_pool, "Zurich Farm").await;
    set_coords(&app, zurich, 8.54, 47.37).await;

    // Bern↔Zurich is ~95 km; a 30 km radius around Bern keeps only Bern.
    let response = app
        .api_client
        .get(format!(
            "{}/farms?lat=46.95&lng=7.45&radius_km=30",
            app.address
        ))
        .send()
        .await
        .unwrap();
    let farms = farms_array(response).await;
    assert_eq!(1, farms.len());
    assert_eq!(bern.to_string(), farms[0]["id"].as_str().unwrap());
    assert_ne!(zurich.to_string(), farms[0]["id"].as_str().unwrap());
}

#[tokio::test]
async fn nearest_sort_requires_a_location() {
    let app = spawn_app(IdempotencyEngine::None).await;

    let response = app
        .api_client
        .get(format!("{}/farms?sort=nearest", app.address))
        .send()
        .await
        .unwrap();
    assert_eq!(StatusCode::BAD_REQUEST.as_u16(), response.status().as_u16());
}

#[tokio::test]
async fn offset_pagination_pages_and_stops() {
    let app = spawn_app(IdempotencyEngine::None).await;
    for i in 0..3 {
        insert_test_farm(&app.db_pool, &format!("Farm {i}")).await;
    }

    let page1: serde_json::Value = app
        .api_client
        .get(format!("{}/farms?limit=2&offset=0", app.address))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(2, page1["farms"].as_array().unwrap().len());
    assert_eq!("2", page1["next_cursor"].as_str().unwrap());

    let page2: serde_json::Value = app
        .api_client
        .get(format!("{}/farms?limit=2&offset=2", app.address))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(1, page2["farms"].as_array().unwrap().len());
    assert!(page2["next_cursor"].is_null(), "last page has no cursor");
}

#[tokio::test]
async fn category_and_group_only_still_work_after_geo_changes() {
    // Regression guard: the sub-categories behavior survives the rewrite.
    let app = spawn_app(IdempotencyEngine::None).await;
    let taxonomy = seed_test_taxonomy(&app.db_pool).await;

    let group_only = insert_test_farm(&app.db_pool, "Group Only").await;
    link_farm_category(&app.db_pool, group_only, taxonomy.vegetables_category_id).await;

    let farms = farms_array(
        app.api_client
            .get(format!("{}/farms?category=vegetables", app.address))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(1, farms.len());
    assert_eq!(group_only.to_string(), farms[0]["id"].as_str().unwrap());
}

/// Pin a farm's `created_at` to `days_ago` days before now, so ordering tests
/// don't depend on insert timing (fixtures all use `now()`).
async fn set_created_days_ago(app: &crate::helpers::TestApp, farm: uuid::Uuid, days_ago: i32) {
    sqlx::query!(
        "UPDATE farms SET created_at = now() - make_interval(days => $1) WHERE id = $2",
        days_ago,
        farm,
    )
    .execute(&app.db_pool)
    .await
    .unwrap();
}

fn ids(farms: &[serde_json::Value]) -> Vec<String> {
    farms
        .iter()
        .map(|f| f["id"].as_str().unwrap().to_string())
        .collect()
}

async fn list(app: &crate::helpers::TestApp, query: &str) -> reqwest::Response {
    app.api_client
        .get(format!("{}/farms?{query}", app.address))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn default_and_unknown_sort_are_newest_first() {
    let app = spawn_app(IdempotencyEngine::None).await;
    let oldest = insert_test_farm(&app.db_pool, "Oldest").await;
    let newest = insert_test_farm(&app.db_pool, "Newest").await;
    let middle = insert_test_farm(&app.db_pool, "Middle").await;
    set_created_days_ago(&app, oldest, 3).await;
    set_created_days_ago(&app, newest, 1).await;
    set_created_days_ago(&app, middle, 2).await;
    let expected = vec![newest.to_string(), middle.to_string(), oldest.to_string()];

    assert_eq!(expected, ids(&farms_array(list(&app, "").await).await));
    // An unrecognised sort falls back to newest rather than failing.
    assert_eq!(
        expected,
        ids(&farms_array(list(&app, "sort=bogus").await).await)
    );
}

#[tokio::test]
async fn sort_by_name_is_alphabetical() {
    let app = spawn_app(IdempotencyEngine::None).await;
    let charlie = insert_test_farm(&app.db_pool, "Charlie Farm").await;
    let alpha = insert_test_farm(&app.db_pool, "Alpha Farm").await;
    let bravo = insert_test_farm(&app.db_pool, "Bravo Farm").await;

    let farms = farms_array(list(&app, "sort=name").await).await;
    assert_eq!(
        vec![alpha.to_string(), bravo.to_string(), charlie.to_string()],
        ids(&farms)
    );
}

#[tokio::test]
async fn sort_by_canton_breaks_ties_newest_first() {
    let app = spawn_app(IdempotencyEngine::None).await;
    let zh = insert_test_farm(&app.db_pool, "Zurich Farm").await;
    let be_old = insert_test_farm(&app.db_pool, "Old Bern Farm").await;
    let be_new = insert_test_farm(&app.db_pool, "New Bern Farm").await;
    set_canton(&app, be_old, "BE").await;
    set_canton(&app, be_new, "BE").await;
    set_created_days_ago(&app, be_old, 5).await;
    set_created_days_ago(&app, be_new, 1).await;

    let farms = farms_array(list(&app, "sort=canton").await).await;
    assert_eq!(
        vec![be_new.to_string(), be_old.to_string(), zh.to_string()],
        ids(&farms)
    );
}

#[tokio::test]
async fn filters_combine_with_and() {
    let app = spawn_app(IdempotencyEngine::None).await;
    let taxonomy = seed_test_taxonomy(&app.db_pool).await;
    let veg = taxonomy.vegetables_category_id;

    let all_three = insert_test_farm(&app.db_pool, "Sonnenhof").await;
    set_canton(&app, all_three, "BE").await;
    link_farm_category(&app.db_pool, all_three, veg).await;

    let wrong_canton = insert_test_farm(&app.db_pool, "Rosenhof").await;
    link_farm_category(&app.db_pool, wrong_canton, veg).await;

    let no_category = insert_test_farm(&app.db_pool, "Lindenhof").await;
    set_canton(&app, no_category, "BE").await;

    let no_text_match = insert_test_farm(&app.db_pool, "Bergweide").await;
    set_canton(&app, no_text_match, "BE").await;
    link_farm_category(&app.db_pool, no_text_match, veg).await;

    let farms = farms_array(list(&app, "category=vegetables&canton=BE&q=hof").await).await;
    assert_eq!(vec![all_three.to_string()], ids(&farms));
}

#[tokio::test]
async fn q_treats_like_wildcards_literally() {
    let app = spawn_app(IdempotencyEngine::None).await;
    let underscore = insert_test_farm(&app.db_pool, "Hof A_B").await;
    let _lookalike = insert_test_farm(&app.db_pool, "Hof AxB").await;

    // `_` must match only a literal underscore, not any character.
    let farms = farms_array(list(&app, "q=a_b").await).await;
    assert_eq!(vec![underscore.to_string()], ids(&farms));

    // `%%%` must not match everything.
    let farms = farms_array(list(&app, "q=%25%25%25").await).await;
    assert!(farms.is_empty(), "literal %%% matches no farm");
}

#[tokio::test]
async fn q_shorter_than_three_characters_is_rejected() {
    let app = spawn_app(IdempotencyEngine::None).await;
    insert_test_farm(&app.db_pool, "Abhof").await;

    // Counted in characters, not bytes: "äb" is 3 bytes but only 2 characters.
    for short in ["ab", "%20ab%20", "%C3%A4b"] {
        let response = list(&app, &format!("q={short}")).await;
        assert_eq!(
            StatusCode::BAD_REQUEST.as_u16(),
            response.status().as_u16(),
            "q={short} should be rejected"
        );
    }

    // Three characters is enough.
    let response = list(&app, "q=abh").await;
    assert_eq!(StatusCode::OK.as_u16(), response.status().as_u16());
    assert_eq!(1, farms_array(response).await.len());

    // Blank after trimming means "no search", as before.
    let response = list(&app, "q=%20%20").await;
    assert_eq!(StatusCode::OK.as_u16(), response.status().as_u16());
    assert_eq!(1, farms_array(response).await.len());
}
