-- Orders and revenue per month
SELECT substr(created_at, 1, 7) AS month,
       count(*) AS orders,
       round(sum(total), 2) AS revenue
FROM orders
GROUP BY month
ORDER BY month;
