-- Best customers by revenue
SELECT c.name, count(*) AS orders, round(sum(o.total), 2) AS revenue
FROM orders o
JOIN customers c ON c.id = o.customer_id
GROUP BY c.name
ORDER BY revenue DESC
LIMIT 20;
