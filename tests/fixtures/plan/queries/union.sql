SELECT id, 'c' AS kind FROM customers WHERE country = 'BR' UNION SELECT id, 'o' FROM orders WHERE status = 'open'
