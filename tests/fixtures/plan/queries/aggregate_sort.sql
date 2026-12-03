SELECT c.country, COUNT(*) AS n, SUM(o.total) AS s FROM orders o JOIN customers c ON c.id = o.customer_id GROUP BY c.country ORDER BY s DESC
