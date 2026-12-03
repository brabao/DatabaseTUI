UPDATE orders SET status = 'shipped' WHERE customer_id IN (SELECT id FROM customers WHERE country = 'BR') AND status = 'open'
