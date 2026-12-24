(
  .orders
  | map(select(.status == "paid"))
  | group_by(.region)
  | map({
      key: .[0].region,
      count: length,
      revenue: (map(.total_cents) | add),
      max_order: (map(.total_cents) | max)
    })
  | sort_by(-.revenue)
  | tojson
),
(
  .orders
  | map(select(.priority == true and (.customer.tier == "gold" or .customer.tier == "platinum")))
  | sort_by(-.total_cents)
  | .[:5]
  | map({
      id: .id,
      customer: .customer.name,
      tier: .customer.tier,
      total_cents: .total_cents,
      item_count: (.items | length)
    })
  | tojson
),
(
  .orders
  | map(select(.status == "paid" or .status == "shipped"))
  | map(.items[])
  | group_by(.category)
  | map({
      key: .[0].category,
      lines: length,
      units: (map(.qty) | add),
      sales_cents: (map(.qty * .unit_cents) | add),
      max_weight: (map(.weight) | max)
    })
  | sort_by(-.sales_cents)
  | tojson
),
(
  .orders
  | map(select(.status != "cancelled" and .status != "refunded"))
  | group_by(.customer.tier)
  | map({
      key: .[0].customer.tier,
      orders: length,
      total_cents: (map(.total_cents) | add)
    })
  | tojson
),
(
  tojson
  | explode
  | reduce .[] as $b ([0, 0]; [.[0] + 1, (.[1] + $b * (.[0] + 1)) % 1000000007])
  | "\(.[0]) \(.[1])"
)
