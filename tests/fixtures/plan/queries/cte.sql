WITH big AS (SELECT customer_id, SUM(total) AS s FROM orders GROUP BY customer_id) SELECT c.name, big.s FROM customers c JOIN big ON big.customer_id = c.id WHERE big.s > 500 ORDER BY big.s DESC
