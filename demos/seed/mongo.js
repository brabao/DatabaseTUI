// Demo data for the MongoDB demo (scripts/demos.sh): a `shop` database with
// customers and orders. Idempotent: running it again rebuilds the same data.
// Applied with: docker compose exec -T mongo60 mongosh --quiet shop --eval "$(<demos/seed/mongo.js)"
//
// The orders' dates are counted back from the day of the run: `at` has a TTL
// index of one year, and fixed dates would expire as the years go by.

db.dropDatabase();

const customers = [
  ["Ana Souza", "ana@example.com", "São Paulo", "2023-02-11"],
  ["Ben Carter", "ben@example.com", "London", "2023-06-03"],
  ["Chloé Martin", "chloe@example.com", "Lyon", "2024-01-20"],
  ["Diego Ruiz", "diego@example.com", "Madrid", "2024-05-14"],
  ["Emma Schulz", "emma@example.com", "Berlin", "2025-03-08"],
  ["Felipe Costa", "felipe@example.com", "Lisbon", "2025-09-27"],
].map(([name, email, city, since], i) => ({
  _id: ObjectId(`65a1c0de00000000000000${(i + 1).toString(16).padStart(2, "0")}`),
  name,
  email,
  city,
  since: new Date(`${since}T09:00:00Z`),
}));
db.customers.insertMany(customers);

const statuses = ["paid", "shipped", "open", "paid", "shipped"];
const skus = ["LAMP-01", "DESK-02", "CHAIR-03", "MUG-04", "RUG-05", "SHELF-06"];
const day = 24 * 60 * 60 * 1000;
const today = new Date();
today.setUTCHours(12, 0, 0, 0);
const orders = [];
for (let i = 0; i < 20; i++) {
  const items = [{ sku: skus[i % 6], qty: (i % 3) + 1 }];
  if (i % 4 === 1) items.push({ sku: skus[(i + 2) % 6], qty: 1 });
  orders.push({
    _id: ObjectId(`65b2d0de00000000000000${(i + 1).toString(16).padStart(2, "0")}`),
    customer_id: customers[(i * 5) % 6]._id,
    total: NumberDecimal((19.9 + ((i * 37) % 180) + (i % 2) * 0.5).toFixed(2)),
    status: statuses[i % 5],
    items,
    at: new Date(today.getTime() - (40 - 2 * i) * day - (i % 7) * 60 * 60 * 1000),
  });
}
db.orders.insertMany(orders);

db.customers.createIndex({ email: 1 }, { unique: true });
db.orders.createIndex({ at: 1 }, { expireAfterSeconds: 31536000 });
