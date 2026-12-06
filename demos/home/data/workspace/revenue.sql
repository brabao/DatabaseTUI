-- Revenue per product category in the last 90 days (PostgreSQL)
SELECT p.category,
       count(DISTINCT o.id) AS orders,
       sum(i.quantity * i.price) AS revenue
FROM shop.orders o
JOIN shop.order_items i ON i.order_id = o.id
JOIN shop.products p ON p.id = i.product_id
WHERE o.status <> 'cancelled'
  AND o.created_at > timestamptz '2026-12-01' - interval '90 days'
GROUP BY p.category
ORDER BY revenue DESC;
