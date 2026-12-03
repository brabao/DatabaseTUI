-- 200 customers, 600 orders, 1800 order items (recursive CTEs).
INSERT INTO customers (id, name, country)
WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200)
SELECT i, CONCAT('customer ', i), CASE i % 4 WHEN 0 THEN 'BR' WHEN 1 THEN 'US' WHEN 2 THEN 'DE' ELSE 'JP' END FROM n;

INSERT INTO orders (id, customer_id, status, total)
WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600)
SELECT i, (i * 7) % 200 + 1, CASE i % 5 WHEN 0 THEN 'open' WHEN 1 THEN 'shipped' WHEN 2 THEN 'paid' ELSE 'closed' END,
       (i * 37) % 1000 + 0.5 FROM n;

INSERT INTO order_items (id, order_id, sku, qty, price)
WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1800)
SELECT i, (i * 11) % 600 + 1, CONCAT('SKU-', i % 50), i % 5 + 1, (i * 13) % 100 + 0.99 FROM n;
