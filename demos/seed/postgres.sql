-- Demo data for the VHS demos (scripts/demos.sh): a `demo` role with a
-- clean password (the compose password is deliberately ugly) and a small
-- `shop` schema. Idempotent: running it again rebuilds the same data.
-- Applied with: docker compose exec -T pg18 psql -U dbtui dbtui

SET client_min_messages = warning;

DO $$
BEGIN
  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'demo') THEN
    CREATE ROLE demo LOGIN PASSWORD 'demo';
  ELSE
    ALTER ROLE demo LOGIN PASSWORD 'demo';
  END IF;
END
$$;

DROP SCHEMA IF EXISTS shop CASCADE;
CREATE SCHEMA shop AUTHORIZATION demo;
ALTER ROLE demo SET search_path = shop, public;
GRANT CONNECT ON DATABASE dbtui TO demo;

SET search_path = shop;

CREATE TABLE customers (
  id         integer PRIMARY KEY,
  name       text NOT NULL,
  email      text NOT NULL UNIQUE,
  country    text NOT NULL,
  created_at timestamptz NOT NULL
);

CREATE TABLE products (
  id       integer PRIMARY KEY,
  name     text NOT NULL,
  category text NOT NULL,
  price    numeric(10, 2) NOT NULL
);

CREATE TABLE orders (
  id          integer PRIMARY KEY,
  customer_id integer NOT NULL REFERENCES customers (id),
  status      text NOT NULL,
  total       numeric(12, 2) NOT NULL DEFAULT 0,
  note        text,
  created_at  timestamptz NOT NULL
);

CREATE TABLE order_items (
  order_id   integer NOT NULL REFERENCES orders (id),
  product_id integer NOT NULL REFERENCES products (id),
  quantity   integer NOT NULL,
  price      numeric(10, 2) NOT NULL,
  PRIMARY KEY (order_id, product_id)
);

-- random() after setseed() gives the same data on every run.
DO $$ BEGIN PERFORM setseed(0.42); END $$;

INSERT INTO customers
SELECT i,
       (ARRAY['Ana', 'João', 'Maria', 'Zoë', 'Łukasz', 'Emma', 'Hiro', 'Lucía', 'Noah', 'Aisha',
              'Chloé', 'Søren', 'Priya', 'Mateo', 'Yuki', 'Olga'])[1 + floor(random() * 16)::int]
         || ' ' ||
       (ARRAY['Souza', 'Pereira', 'Conceição', 'Müller', 'Nowak', 'Johnson', 'Tanaka', 'García',
              'Smith', 'Khan', 'Martin', 'Larsen', 'Patel', 'Rossi', 'Sato', 'Ivanova'])[1 + floor(random() * 16)::int],
       'customer' || i || '@example.com',
       (ARRAY['BR', 'PT', 'DE', 'PL', 'US', 'JP', 'ES', 'GB', 'IN', 'FR'])[1 + floor(random() * 10)::int],
       date_trunc('second', timestamptz '2024-01-01 09:00+00' + random() * interval '700 days')
FROM generate_series(1, 500) AS i;

INSERT INTO products
SELECT i,
       (ARRAY['Mechanical keyboard', 'USB-C hub', 'Monitor arm', 'Desk lamp', 'Notebook',
              'Wireless mouse', 'Headphones', 'Webcam', 'Laptop stand', 'Coffee mug'])[(i - 1) % 10 + 1]
         || ' ' || chr(65 + (i - 1) / 10),
       (ARRAY['peripherals', 'accessories', 'furniture', 'lighting', 'stationery',
              'peripherals', 'audio', 'peripherals', 'furniture', 'kitchen'])[(i - 1) % 10 + 1],
       round((9.90 + random() * 240)::numeric, 2)
FROM generate_series(1, 60) AS i;

-- Some customers buy far more than others (power of random()).
INSERT INTO orders (id, customer_id, status, note, created_at)
SELECT i,
       1 + floor(power(random(), 1.6) * 500)::int,
       (ARRAY['paid', 'paid', 'shipped', 'shipped', 'shipped', 'pending', 'cancelled'])[1 + floor(random() * 7)::int],
       CASE WHEN i % 50 = 7 THEN E'Gift order\nDeliver after 6pm\nCall before arriving'
            WHEN random() < 0.6 THEN NULL
            ELSE (ARRAY['Leave at the door', 'Gift wrap, please', 'Fragile', 'Ring twice',
                        'Office hours only', 'Invoice to finance@example.com'])[1 + floor(random() * 6)::int]
       END,
       date_trunc('second', timestamptz '2025-01-01 08:00+00' + i * interval '50 minutes'
                         + random() * interval '40 minutes')
FROM generate_series(1, 20000) AS i;

INSERT INTO order_items
SELECT o.id,
       1 + floor(random() * 60)::int,
       1 + floor(power(random(), 2) * 5)::int,
       0
FROM orders o
CROSS JOIN LATERAL generate_series(1, 1 + o.id * 7 % 4) AS k
ON CONFLICT DO NOTHING;

UPDATE order_items i SET price = p.price FROM products p WHERE p.id = i.product_id;

UPDATE orders o
SET total = s.total
FROM (SELECT order_id, sum(quantity * price) AS total FROM order_items GROUP BY order_id) s
WHERE s.order_id = o.id;

CREATE INDEX orders_customer_id_idx ON orders (customer_id);
CREATE INDEX orders_created_at_idx ON orders (created_at);
CREATE INDEX order_items_product_id_idx ON order_items (product_id);

ALTER TABLE customers OWNER TO demo;
ALTER TABLE products OWNER TO demo;
ALTER TABLE orders OWNER TO demo;
ALTER TABLE order_items OWNER TO demo;

ANALYZE customers, products, orders, order_items;
