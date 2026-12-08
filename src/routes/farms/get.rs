use crate::{
    domain::farm::{Address, Canton, Name, Point, StockStatus},
    domain::language::Language,
    routes::farms::{
        FarmDetailResponse, FarmError, FarmListResponse, FarmResponse, FarmRow, ProductDto,
    },
    taxonomy::TaxonomySnapshot,
};
use actix_web::{HttpResponse, web};
use anyhow::Context;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::HashMap;
use uuid::Uuid;

/// Shortest accepted `q`, in characters. The search is served by a trigram
/// index (migration 20261207232036), and a term under 3 characters has no
/// trigrams, so the index would match every farm and each would be re-checked.
const MIN_QUERY_CHARS: usize = 3;

/// Query parameters accepted by `GET /farms/{id}`.
#[derive(Debug, serde::Deserialize)]
pub struct FarmDetailQuery {
    /// Display language for labels — see `FarmListQuery::lang`.
    pub lang: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
pub struct FarmPath {
    id: String,
}

#[derive(Debug, serde::Deserialize)]
pub struct FarmListQuery {
    /// Comma-separated category (group) slugs, e.g. `?category=fruits,vegetables`.
    /// Matches farms in the group directly OR via a product in it ("any of").
    pub category: Option<String>,
    /// Comma-separated product slugs, e.g. `?product=strawberries,cherries`.
    pub product: Option<String>,
    /// `"all"` requires every product; anything else (or absent) means "any of".
    pub r#match: Option<String>,
    /// Comma-separated canton codes, e.g. `?canton=ZH,BE`.
    pub canton: Option<String>,
    /// Free-text query matched against farm name, address and product names.
    pub q: Option<String>,
    /// The requester's location. When both are given, each farm carries a
    /// `distance_km`, `radius_km` can filter, and `sort=nearest` is allowed.
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    /// Keep only farms within this many km of `lat`/`lng`.
    pub radius_km: Option<f64>,
    /// `newest` (default) | `name` | `canton` | `nearest` (needs lat/lng).
    pub sort: Option<String>,
    /// Display language for labels: `en` (default) | `de` | `fr` | `it` | `rm`.
    /// Filtering is unaffected — slugs stay language-independent.
    pub lang: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_limit() -> i64 {
    20
}

/// How a page of farms is ordered.
///
/// Each variant is its own fixed `ORDER BY`. A single `ORDER BY CASE WHEN
/// $sort = ...` only lets Postgres use `farms_created_at_id_desc_idx` while it
/// plans with the actual parameter; once it switches the prepared statement to
/// a generic plan it has to sort every matching farm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Newest,
    Name,
    Canton,
    Nearest,
}

impl Sort {
    /// Anything unrecognised (or absent) means newest, as it always has.
    fn parse(raw: Option<&str>) -> Self {
        match raw {
            Some("name") => Self::Name,
            Some("canton") => Self::Canton,
            Some("nearest") => Self::Nearest,
            _ => Self::Newest,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Name => "name",
            Self::Canton => "canton",
            Self::Nearest => "nearest",
        }
    }

    /// Newest first breaks every tie, and `id` makes the order total, so
    /// offset pages never overlap or skip a farm.
    fn order_by(self) -> &'static str {
        match self {
            Self::Newest => "f.created_at DESC, f.id DESC",
            Self::Name => "f.name ASC, f.created_at DESC, f.id DESC",
            Self::Canton => "f.canton ASC, f.created_at DESC, f.id DESC",
            Self::Nearest => "f.distance_km ASC NULLS LAST, f.created_at DESC, f.id DESC",
        }
    }
}

/// Escape LIKE/ILIKE wildcards in user input so `%` and `_` are literal.
fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    for ch in input.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[tracing::instrument(name = "List farms", skip(pool, taxonomy))]
pub async fn get_all(
    query: web::Query<FarmListQuery>,
    pool: web::Data<PgPool>,
    taxonomy: web::Data<TaxonomySnapshot>,
) -> Result<HttpResponse, FarmError> {
    let limit = query.limit.clamp(1, 100);
    let offset = query.offset.max(0);
    // Resolve the display language up front so an unsupported code fails the
    // request before any database work, the same way unknown slugs do.
    let language = Language::from_query(query.lang.as_deref())
        .map_err(|e| FarmError::ValidationError(e.to_string()))?;
    let sort = Sort::parse(query.sort.as_deref());

    // Resolve product slugs to ids (early 400 on any unknown slug).
    let product_ids = resolve_slugs(&query.product, |slug| taxonomy.id_for_slug(slug), "product")?;
    // Resolve category slugs to ids.
    let category_ids = resolve_slugs(
        &query.category,
        |slug| taxonomy.category_id_for_slug(slug),
        "category",
    )?;

    let match_all = query.r#match.as_deref() == Some("all");

    let canton_codes: Vec<String> = query
        .canton
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(|c| c.trim().to_uppercase())
        .filter(|c| !c.is_empty())
        .collect();

    // Blank after trimming means "no search".
    let q = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(q) = q
        && q.chars().count() < MIN_QUERY_CHARS
    {
        return Err(FarmError::ValidationError(format!(
            "q must be at least {MIN_QUERY_CHARS} characters."
        )));
    }
    let q_pattern = q.map(|s| format!("%{}%", escape_like(s)));

    // Distance-dependent features need a location.
    if (sort == Sort::Nearest || query.radius_km.is_some())
        && (query.lat.is_none() || query.lng.is_none())
    {
        return Err(FarmError::ValidationError(
            "lat and lng are required for nearest sort or radius filtering.".to_string(),
        ));
    }

    let farms = list_farms(
        &pool,
        ListParams {
            category_ids: &category_ids,
            product_ids: &product_ids,
            match_all,
            canton_codes: &canton_codes,
            q_pattern: q_pattern.as_deref(),
            lat: query.lat,
            lng: query.lng,
            radius_km: query.radius_km,
            sort,
            limit,
            offset,
        },
    )
    .await?;

    // A full page implies there may be more; hand back the next offset.
    let next_cursor = if farms.len() as i64 == limit {
        Some((offset + limit).to_string())
    } else {
        None
    };

    Ok(HttpResponse::Ok().json(FarmListResponse {
        farms,
        next_cursor,
        lang: language,
    }))
}

/// Resolve a comma-separated slug list to ids via `resolver`, 400 on unknown.
/// Deduplicated: `match=all` compares COUNT(DISTINCT id) to cardinality(), so a
/// repeated slug (`?product=x,x`) would inflate the target and match nothing.
fn resolve_slugs<T: Ord>(
    raw: &Option<String>,
    resolver: impl Fn(&str) -> Option<T>,
    kind: &str,
) -> Result<Vec<T>, FarmError> {
    let Some(csv) = raw else {
        return Ok(Vec::new());
    };
    let mut ids = Vec::new();
    for slug in csv.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let id = resolver(slug)
            .ok_or_else(|| FarmError::ValidationError(format!("Unknown {kind} '{slug}'.")))?;
        ids.push(id);
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

struct ListParams<'a> {
    category_ids: &'a [i16],
    product_ids: &'a [i32],
    match_all: bool,
    canton_codes: &'a [String],
    q_pattern: Option<&'a str>,
    lat: Option<f64>,
    lng: Option<f64>,
    radius_km: Option<f64>,
    sort: Sort,
    limit: i64,
    offset: i64,
}

/// One row of the page query, before products and categories are attached.
#[derive(sqlx::FromRow)]
struct FarmListRow {
    id: Uuid,
    name: Name,
    address: Address,
    canton: Canton,
    coordinates: Point,
    created_at: DateTime<Utc>,
    updated_at: Option<DateTime<Utc>>,
    distance_km: Option<f64>,
}

/// The page query, containing only the clauses this request uses.
///
/// It is built per request rather than written once with every filter made
/// optional (`$n IS NULL OR ...`, `cardinality($n) = 0 OR ...`), because that
/// form defeats the planner: a subquery under an `OR` cannot be turned into a
/// join, so Postgres re-checks it farm by farm while walking the whole table,
/// and the trigram index on name/address is never used. Measured at 100k
/// farms, a search with few matches went from ~86 ms reading every farm to
/// ~0.3 ms. With each filter a plain `f.id IN (...)`, Postgres can start from
/// the matches or walk in sort order, whichever its estimates favour.
///
/// Only `&'static str` fragments are pushed as SQL; every request value goes
/// through `push_bind`.
fn build_list_query(params: &ListParams<'_>) -> QueryBuilder<Postgres> {
    let mut qb = QueryBuilder::new(
        "SELECT f.id, f.name, f.address, f.canton, f.coordinates, \
                f.created_at, f.updated_at, f.distance_km \
         FROM (SELECT id, name, address, canton, coordinates, created_at, updated_at, ",
    );

    // Great-circle distance in km, computed once here so the radius filter and
    // `sort=nearest` both reuse it. Only with a full location.
    match (params.lat, params.lng) {
        (Some(lat), Some(lng)) => {
            qb.push("6371.0 * acos(least(1, greatest(-1, sin(radians(")
                .push_bind(lat)
                .push(")) * sin(radians(coordinates[1])) + cos(radians(")
                .push_bind(lat)
                .push(")) * cos(radians(coordinates[1])) * cos(radians(coordinates[0] - ")
                .push_bind(lng)
                .push("))))) AS distance_km");
        }
        _ => {
            qb.push("NULL::float8 AS distance_km");
        }
    }
    qb.push(" FROM farms) f WHERE true");

    // A farm is in a category directly, or through a product in it.
    if !params.category_ids.is_empty() {
        qb.push(
            " AND f.id IN (SELECT fc.farm_id FROM farm_categories fc \
             WHERE fc.category_id = ANY(",
        )
        .push_bind(params.category_ids)
        .push(
            ") UNION SELECT fp.farm_id FROM farm_products fp \
             JOIN products p ON p.id = fp.product_id WHERE p.category_id = ANY(",
        )
        .push_bind(params.category_ids)
        .push("))");
    }

    // Any of the products, or with `match=all` every one of them. The ids are
    // deduplicated by `resolve_slugs`, so the count is the number to reach.
    if !params.product_ids.is_empty() {
        qb.push(" AND f.id IN (SELECT fp.farm_id FROM farm_products fp WHERE fp.product_id = ANY(")
            .push_bind(params.product_ids)
            .push(")");
        if params.match_all {
            qb.push(" GROUP BY fp.farm_id HAVING count(DISTINCT fp.product_id) = ")
                .push_bind(params.product_ids.len() as i64);
        }
        qb.push(")");
    }

    if !params.canton_codes.is_empty() {
        qb.push(" AND f.canton = ANY(")
            .push_bind(params.canton_codes)
            .push(")");
    }

    // Free text over farm name and address (trigram index) and product names
    // (183 rows, no index needed).
    if let Some(pattern) = params.q_pattern {
        qb.push(" AND f.id IN (SELECT m.id FROM farms m WHERE m.name ILIKE ")
            .push_bind(pattern)
            .push(" OR m.address ILIKE ")
            .push_bind(pattern)
            .push(
                " UNION SELECT fpq.farm_id FROM farm_products fpq \
                 JOIN products pq ON pq.id = fpq.product_id WHERE pq.key_de ILIKE ",
            )
            .push_bind(pattern)
            .push(" OR pq.name_en ILIKE ")
            .push_bind(pattern)
            .push(")");
    }

    // Without a location distance_km is NULL, and `NULL <= r` drops the farm.
    // The handler rejects a radius without lat/lng before getting here.
    if let Some(radius_km) = params.radius_km {
        qb.push(" AND f.distance_km <= ").push_bind(radius_km);
    }

    qb.push(" ORDER BY ")
        .push(params.sort.order_by())
        .push(" LIMIT ")
        .push_bind(params.limit)
        .push(" OFFSET ")
        .push_bind(params.offset);
    qb
}

#[tracing::instrument(
    name = "Query farms page",
    skip(pool, params),
    fields(sort = params.sort.as_str())
)]
async fn list_farms(pool: &PgPool, params: ListParams<'_>) -> Result<Vec<FarmResponse>, FarmError> {
    let farm_rows = build_list_query(&params)
        .build_query_as::<FarmListRow>()
        .fetch_all(pool)
        .await
        .context("Failed to page farms.")?;

    let farm_ids: Vec<Uuid> = farm_rows.iter().map(|f| f.id).collect();
    let direct_categories_by_farm = load_direct_categories(pool, &farm_ids).await?;
    let mut products_by_farm = load_products(pool, &farm_ids).await?;

    let mut responses = Vec::with_capacity(farm_rows.len());
    for farm in farm_rows {
        let products = products_by_farm.remove(&farm.id).unwrap_or_default();
        let direct = direct_categories_by_farm
            .get(&farm.id)
            .cloned()
            .unwrap_or_default();
        let categories = derive_categories(&direct, &products);
        responses.push(FarmResponse {
            id: farm.id,
            name: farm.name,
            address: farm.address,
            canton: farm.canton,
            coordinates: farm.coordinates,
            categories,
            products,
            distance_km: farm.distance_km,
            created_at: farm.created_at,
            updated_at: farm.updated_at,
        });
    }

    Ok(responses)
}

/// Direct group-level memberships for a page of farms (no N+1).
async fn load_direct_categories(
    pool: &PgPool,
    farm_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<String>>, FarmError> {
    let rows = sqlx::query!(
        r#"
        SELECT fc.farm_id, c.slug AS "slug!"
        FROM farm_categories fc
        JOIN product_categories c ON c.id = fc.category_id
        WHERE fc.farm_id = ANY($1)
        "#,
        farm_ids,
    )
    .fetch_all(pool)
    .await
    .context("Failed to load farm categories.")?;

    let mut by_farm: HashMap<Uuid, Vec<String>> = HashMap::new();
    for row in rows {
        by_farm.entry(row.farm_id).or_default().push(row.slug);
    }
    Ok(by_farm)
}

/// Products for a page of farms (no N+1).
async fn load_products(
    pool: &PgPool,
    farm_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<ProductDto>>, FarmError> {
    let rows = sqlx::query!(
        r#"
        SELECT
            fp.farm_id,
            p.slug              AS "slug!",
            p.key_de            AS "name_de!",
            p.name_en,
            c.slug              AS "group_slug!",
            fp.status           AS "status: StockStatus",
            fp.last_confirmed_at
        FROM farm_products fp
        JOIN products p ON p.id = fp.product_id
        JOIN product_categories c ON c.id = p.category_id
        WHERE fp.farm_id = ANY($1)
        ORDER BY p.slug
        "#,
        farm_ids,
    )
    .fetch_all(pool)
    .await
    .context("Failed to load farm products.")?;

    let mut by_farm: HashMap<Uuid, Vec<ProductDto>> = HashMap::new();
    for row in rows {
        by_farm.entry(row.farm_id).or_default().push(ProductDto {
            slug: row.slug,
            name_de: row.name_de,
            name_en: row.name_en,
            group: row.group_slug,
            status: row.status,
            last_confirmed_at: row.last_confirmed_at,
        });
    }
    Ok(by_farm)
}

#[tracing::instrument(name = "Get farm by id", skip(pool))]
pub async fn get_by_id(
    path: web::Path<FarmPath>,
    query: web::Query<FarmDetailQuery>,
    pool: web::Data<PgPool>,
) -> Result<HttpResponse, FarmError> {
    let language = Language::from_query(query.lang.as_deref())
        .map_err(|e| FarmError::ValidationError(e.to_string()))?;
    let farm_id = Uuid::parse_str(&path.id)
        .map_err(|_| FarmError::ValidationError("Invalid farm id.".to_string()))?;

    match get_farm_by_id(farm_id, &pool).await? {
        Some(farm) => Ok(HttpResponse::Ok().json(FarmDetailResponse {
            farm,
            lang: language,
        })),
        None => Err(FarmError::NotFound),
    }
}

#[tracing::instrument(name = "Query single farm", skip(pool))]
async fn get_farm_by_id(farm_id: Uuid, pool: &PgPool) -> Result<Option<FarmResponse>, FarmError> {
    let farm = sqlx::query_as!(
        FarmRow,
        r#"
        SELECT
            f.id,
            f.name        AS "name: Name",
            f.address     AS "address: Address",
            f.canton      AS "canton: Canton",
            f.coordinates AS "coordinates: Point",
            f.created_at,
            f.updated_at
        FROM farms f
        WHERE f.id = $1
        "#,
        farm_id,
    )
    .fetch_optional(pool)
    .await
    .context("Failed to fetch farm.")?;

    let Some(farm) = farm else {
        return Ok(None);
    };

    let mut products_by_farm = load_products(pool, &[farm.id]).await?;
    let products = products_by_farm.remove(&farm.id).unwrap_or_default();
    let direct_categories_by_farm = load_direct_categories(pool, &[farm.id]).await?;
    let direct = direct_categories_by_farm
        .get(&farm.id)
        .cloned()
        .unwrap_or_default();
    let categories = derive_categories(&direct, &products);

    Ok(Some(FarmResponse {
        id: farm.id,
        name: farm.name,
        address: farm.address,
        canton: farm.canton,
        coordinates: farm.coordinates,
        categories,
        products,
        distance_km: None,
        created_at: farm.created_at,
        updated_at: farm.updated_at,
    }))
}

/// Distinct, sorted category (group) slugs for a farm: the union of its direct
/// group memberships and the groups of the products it lists. This is what lets
/// a farm surface under a category whether its data is coarse (group only) or
/// granular (specific products).
fn derive_categories(direct: &[String], products: &[ProductDto]) -> Vec<String> {
    let mut categories: Vec<String> = direct.to_vec();
    categories.extend(products.iter().map(|p| p.group.clone()));
    categories.sort();
    categories.dedup();
    categories
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params<'a>(sort: Sort) -> ListParams<'a> {
        ListParams {
            category_ids: &[],
            product_ids: &[],
            match_all: false,
            canton_codes: &[],
            q_pattern: None,
            lat: None,
            lng: None,
            radius_km: None,
            sort,
            limit: 20,
            offset: 0,
        }
    }

    #[test]
    fn unfiltered_query_has_no_filter_clauses() {
        let p = params(Sort::Newest);
        let sql = build_list_query(&p).into_string();
        assert!(!sql.contains(" IN ("), "{sql}");
        assert!(!sql.contains("ANY("), "{sql}");
        assert!(sql.contains("NULL::float8 AS distance_km"), "{sql}");
        assert!(
            sql.ends_with("ORDER BY f.created_at DESC, f.id DESC LIMIT $1 OFFSET $2"),
            "{sql}"
        );
    }

    /// The point of building the query: no filter is wrapped in an `OR` that
    /// would stop Postgres turning it into a join.
    #[test]
    fn filters_are_plain_conjuncts() {
        let cantons = ["BE".to_string()];
        let p = ListParams {
            category_ids: &[1],
            product_ids: &[2, 3],
            match_all: true,
            canton_codes: &cantons,
            q_pattern: Some("%hof%"),
            lat: Some(46.95),
            lng: Some(7.45),
            radius_km: Some(10.0),
            ..params(Sort::Nearest)
        };
        let sql = build_list_query(&p).into_string();
        assert!(!sql.contains(" OR f."), "{sql}");
        assert!(!sql.contains("IS NULL"), "{sql}");
        assert!(!sql.contains("cardinality"), "{sql}");
        assert_eq!(3, sql.matches("AND f.id IN (").count(), "{sql}");
        assert!(
            sql.contains("HAVING count(DISTINCT fp.product_id) = "),
            "{sql}"
        );
        assert!(sql.contains("AND f.canton = ANY("), "{sql}");
        assert!(sql.contains("AND f.distance_km <= "), "{sql}");
        assert!(
            sql.contains("ORDER BY f.distance_km ASC NULLS LAST, f.created_at DESC, f.id DESC"),
            "{sql}"
        );
    }

    #[test]
    fn match_any_does_not_group() {
        let p = ListParams {
            product_ids: &[2, 3],
            ..params(Sort::Newest)
        };
        let sql = build_list_query(&p).into_string();
        assert!(!sql.contains("HAVING"), "{sql}");
    }

    #[test]
    fn every_sort_ends_on_a_total_order() {
        for raw in [
            None,
            Some("bogus"),
            Some("name"),
            Some("canton"),
            Some("nearest"),
        ] {
            let sort = Sort::parse(raw);
            assert!(
                sort.order_by().ends_with("f.created_at DESC, f.id DESC"),
                "{raw:?}"
            );
        }
        assert_eq!(Sort::Newest, Sort::parse(Some("bogus")));
        assert_eq!(Sort::Newest, Sort::parse(None));
    }
}
