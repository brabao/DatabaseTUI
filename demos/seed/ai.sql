-- Data of the AI demo (demos/ai.tape) only: a table big enough that a query on
-- one order reads visibly slower without an index on order_id. scripts/demos.sh
-- applies it before that tape and demos/seed/ai-drop.sql after it, so no other
-- demo shows it. Same rows on every run (setseed).
SET search_path = shop;

DROP TABLE IF EXISTS order_events;

CREATE TABLE order_events (
  id         bigint PRIMARY KEY,
  order_id   integer NOT NULL,
  kind       text NOT NULL,
  created_at timestamptz NOT NULL
);

DO $$ BEGIN PERFORM setseed(0.42); END $$;

INSERT INTO order_events
SELECT i,
       1 + floor(random() * 20000)::int,
       (ARRAY['created', 'paid', 'packed', 'shipped', 'delivered', 'refunded'])[1 + floor(random() * 6)::int],
       timestamptz '2025-01-01 08:00+00' + i * interval '33 seconds'
FROM generate_series(1, 1500000) AS i;

ALTER TABLE order_events OWNER TO demo;

ANALYZE order_events;
