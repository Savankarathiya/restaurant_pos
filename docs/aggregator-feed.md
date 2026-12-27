# Aggregator order feed

Each aggregator channel can have a live order feed. The POS checks it on a
timer when the computer has internet. When only a phone or tablet has
internet, the tablet page checks the feed and relays the orders to the POS.

## Request

```
GET <feed address>
Accept: application/json
Authorization: Bearer <API key>
```

- The address must use `https://`. Plain `http://` is allowed only for a
  bridge running on the POS computer itself (`127.0.0.1` or `localhost`).
- The `Authorization` header is sent only when an API key is saved.
- Redirects are not followed.
- For the tablet relay, the feed must allow cross-origin requests (CORS) from
  the tablet page, including the `Authorization` header.

## Response

```json
{
  "orders": [
    {
      "external_order_id": "SW-12345",
      "food_value_paise": 24000,
      "lines": [
        {
          "external_id": "item-17",
          "item_name": "Masala Dosa",
          "quantity": 2,
          "unit_price_paise": 12000
        }
      ]
    }
  ]
}
```

A bare list of orders also works. Amounts are whole paise. `food_value_paise`
and `external_id` are optional. An order whose `external_order_id` is already
recorded for that channel is skipped, so the feed can keep returning recent
orders. New orders arrive as Received and wait for staff to accept them.

## Tablet relay

The tablet page posts what it received to `POST /api/feed` on the POS:

```json
{ "pairing_code": "123456", "channel": "swiggy", "feed": { "orders": [] } }
```

The API key saved on the POS is never sent to the tablet. The tablet keeps its
own key for as long as that browser tab stays open.
