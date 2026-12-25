# Backlog

Options agreed as possible later, deliberately not built yet. Everything here
should be configurable per restaurant when it is built.

## Invoice sharing

- **Email invoices.** Send the invoice to the customer's email address.
- **WhatsApp invoices.** Send the invoice to the customer's WhatsApp number.
- **SMS invoices.** Send a short bill summary or a link by SMS.
- **PDF export.** Save or share an invoice as a PDF file.

## Printing

- **Direct thermal printing (ESC/POS).** Print straight to the receipt printer
  with no Windows print dialog.
- **Cash drawer.** Open the cash drawer when a cash bill is printed.
- **Automatic paper cut** after each bill or KOT.
- **Multiple printers.** Route KOTs to different kitchen stations (e.g. a
  separate bar printer) and bills to the counter printer.
- **Logo on invoice.** Print the restaurant's logo at the top of the bill.
- **UPI payment QR on the bill.** Print a QR code for the bill amount.
- **Aggregator order printing.**
- **Silent printing to a saved printer.** Skip the Windows print dialog and
  print straight to a printer chosen in Settings (separate bill and KOT
  printers). This also lets the app know whether a print was cancelled; today
  every print attempt is counted, even if the dialog is cancelled.

## Floor service

- **Move or merge tables.** Move an open order from one table to another
  (e.g. guests shift from T3 to T5), or combine two tables' orders into one
  bill. Today each table has at most one open order and orders can't move.
- **Split payment.** Pay one bill with more than one method, e.g. part cash
  and part UPI. Today a bill has exactly one payment method.

## Billing and tax

- **Per-item GST rate.** Override the shop-wide GST rate for a category or
  an item. Today every item uses the one shop-wide rate. Parked until it's
  clear whether any restaurant needs it.

## Product and licensing

- **Module-based editions.** One master app; each restaurant gets only the
  modules it pays for (e.g. floor service, printing, aggregators, dashboard).
  The app always runs on the restaurant's own computer, never in the cloud.

## Backup and restore

- **Vendor master key (to decide).** A key held only by us that can open any
  restaurant's backup, for support when both the password and recovery key
  are lost. The file format already allows an extra key slot; how the key is
  kept, who may use it and how restaurants are told about it are still open.
- **Restore for owners only.** Once staff logins exist, only the owner role
  may restore or change backup settings.

## Later slices (not started)

- Dashboard (sales and GST summaries)
- Aggregator intake (Swiggy/Zomato orders, menu item mapping)
