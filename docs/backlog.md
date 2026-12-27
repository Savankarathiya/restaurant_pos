# Backlog

Options agreed as possible later, deliberately not built yet. Everything here
should be configurable per restaurant when it is built.

## Invoice sharing

- **Email invoices.** Send the invoice to the customer's email address.
- **WhatsApp invoices.** Send the invoice to the customer's WhatsApp number.
- **SMS invoices.** Send a short bill summary or a link by SMS.
- **PDF export.** Save or share an invoice as a PDF file.

## Printing

- **Cash drawer.** Open the cash drawer when a cash bill is printed.

## Billing and tax

- **Per-item GST rate.** Override the shop-wide GST rate for a category or
  an item. Today every item uses the one shop-wide rate. Parked until it's
  clear whether any restaurant needs it.

## Aggregators

- **Official Swiggy and Zomato partner APIs.** The POS and the tablet page can
  already pull orders from a JSON feed (see `aggregator-feed.md`). Once partner
  access is granted, map each platform's own order format and sign-in onto
  that feed.
