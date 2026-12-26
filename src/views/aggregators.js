import { api } from "../api.js";
import { formatPaise, parseRupees, paiseToInput } from "../money.js";
import { printKot } from "../print.js";
import { attempt, el, formatTime, toast } from "../ui.js";

const NEXT_LABEL = {
  accepted: "Start preparing",
  preparing: "Mark ready",
  ready: "Rider picked up",
  picked_up: "Mark delivered",
};

const STATUS_LABEL = {
  received: "Received",
  accepted: "Accepted",
  preparing: "Preparing",
  ready: "Ready",
  picked_up: "Picked up",
  delivered: "Delivered",
  cancelled: "Cancelled",
};

function rupeesField(value = "") {
  return el("input", { type: "text", inputmode: "decimal", value, placeholder: "0.00" });
}

export async function renderAggregators(app) {
  const loaded = await attempt(() =>
    Promise.all([
      api.listAggregatorChannels(false),
      api.listAggregatorOrders(false),
      api.aggregatorLinkStatus(),
      api.listMenuMappings(),
      api.listMenuItems(false),
    ]),
  );
  if (!loaded) return;
  const [channels, orders, link, mappings, menu] = loaded;
  const enabled = channels.filter((channel) => channel.enabled);

  const reload = () => renderAggregators(app);

  app.panel.replaceChildren(
    el("div", { class: "view-header" }, el("h2", {}, "Aggregators")),
    el(
      "p",
      { class: "muted" },
      "Enter Swiggy and Zomato orders here, or from a phone or tablet on the restaurant Wi-Fi. A live pull from Swiggy or Zomato needs partner access, which is not connected yet. The sale is recorded when the order is marked delivered, with no restaurant GST.",
    ),
    linkCard(link, reload),
    newOrderCard(enabled, reload),
    el("h3", {}, "Open orders"),
    orders.length === 0
      ? el("p", { class: "muted" }, "No open aggregator orders.")
      : el("div", { class: "aggregator-orders" }, orders.map((order) => orderCard(order, reload))),
    mappingCard(channels, mappings, menu, reload),
    channelCard(channels, reload),
  );
}

function linkCard(link, reload) {
  const urls = link.addresses.map((ip) => `http://${ip}:${link.settings.port}`);
  return el(
    "section",
    { class: "settings-form" },
    el("h3", {}, "Phone or tablet"),
    el(
      "p",
      { class: "muted" },
      link.listening
        ? "The POS is waiting for orders on this Wi-Fi."
        : link.settings.enabled
          ? "The tablet link is not listening."
          : "The tablet link is turned off.",
    ),
    link.error ? el("p", { class: "error" }, link.error) : null,
    el("p", {}, `Pairing code: ${link.settings.pairing_code}`),
    urls.length
      ? el(
          "ul",
          {},
          urls.map((url) => el("li", {}, url)),
        )
      : el("p", { class: "muted" }, "No Wi-Fi address was found. Check that this computer is on the restaurant network."),
    el(
      "p",
      { class: "muted" },
      "On the phone or tablet, open one of those addresses and enter the pairing code. Windows may ask to allow Restaurent POS on private networks.",
    ),
    el(
      "div",
      { class: "inline-form" },
      el(
        "button",
        {
          onclick: async () => {
            const code = await attempt(() => api.newAggregatorPairingCode());
            if (code) {
              toast("New pairing code saved");
              reload();
            }
          },
        },
        "New pairing code",
      ),
      el(
        "button",
        {
          onclick: async () => {
            const saved = await attempt(() =>
              api.saveAggregatorLink({ ...link.settings, enabled: !link.settings.enabled }),
            );
            if (saved !== undefined) reload();
          },
        },
        link.settings.enabled ? "Turn tablet link off" : "Turn tablet link on",
      ),
    ),
  );
}

function newOrderCard(channels, reload) {
  if (channels.length === 0) {
    return el("p", { class: "muted" }, "Turn on Swiggy or Zomato before entering an order.");
  }
  const channel = el(
    "select",
    {},
    channels.map((item) => el("option", { value: item.code }, item.label)),
  );
  const orderNo = el("input", { type: "text", placeholder: "Order number" });
  const linesBox = el("div", { class: "aggregator-lines" });
  const foodValue = rupeesField();
  const addLine = () => {
    const name = el("input", { type: "text", placeholder: "Item on the ticket" });
    const externalId = el("input", { type: "text", placeholder: "Item id, if shown" });
    const qty = el("input", { type: "number", value: "1", min: "1" });
    const price = rupeesField();
    linesBox.append(el("div", { class: "inline-form" }, name, externalId, qty, price));
  };
  addLine();

  return el(
    "section",
    { class: "settings-form" },
    el("h3", {}, "New order"),
    el("div", { class: "inline-form" }, channel, orderNo),
    linesBox,
    el("button", { type: "button", onclick: addLine }, "Add item"),
    el(
      "div",
      { class: "form-row" },
      el("label", {}, "Food value"),
      foodValue,
      el("small", { class: "muted" }, "Leave blank to use the sum of the item prices."),
    ),
    el(
      "button",
      {
        class: "primary",
        onclick: async () => {
          const lines = [];
          for (const row of linesBox.children) {
            const [name, externalId, qty, price] = row.querySelectorAll("input");
            if (!name.value.trim() && !price.value.trim()) continue;
            const paise = parseRupees(price.value);
            const quantity = Number(qty.value);
            if (paise === null || !Number.isInteger(quantity) || quantity < 1) {
              toast("Each item needs a quantity and a price in rupees.", "error");
              return;
            }
            lines.push({
              external_id: externalId.value.trim() || null,
              item_name: name.value,
              quantity,
              unit_price_paise: paise,
            });
          }
          let food = null;
          if (foodValue.value.trim()) {
            food = parseRupees(foodValue.value);
            if (food === null) {
              toast("Food value must be an amount in rupees.", "error");
              return;
            }
          }
          const saved = await attempt(() =>
            api.receiveAggregatorOrder({
              channel: channel.value,
              external_order_id: orderNo.value,
              lines,
              food_value_paise: food,
            }),
          );
          if (saved) {
            toast("Order received");
            reload();
          }
        },
      },
      "Receive order",
    ),
  );
}

function orderCard(order, reload) {
  const food = rupeesField(paiseToInput(order.food_value_paise));
  const reason = el("input", { type: "text", placeholder: "Cancel reason" });
  const closed = order.status === "delivered" || order.status === "cancelled";
  return el(
    "article",
    { class: "aggregator-order" },
    el(
      "div",
      { class: "view-header" },
      el("strong", {}, `${order.channel_label} ${order.external_order_id}`),
      el("span", { class: "muted" }, `${STATUS_LABEL[order.status] ?? order.status} · ${formatTime(order.received_at)}`),
    ),
    el(
      "table",
      { class: "list" },
      el(
        "tbody",
        {},
        order.lines.map((line) =>
          el(
            "tr",
            {},
            el("td", {}, `${line.quantity} × ${line.kitchen_name}`),
            el("td", { class: "num" }, formatPaise(line.line_total_paise)),
          ),
        ),
      ),
    ),
    el(
      "div",
      { class: "inline-form" },
      el("label", {}, "Food value"),
      food,
      closed
        ? el("span", {}, formatPaise(order.food_value_paise))
        : el(
            "button",
            {
              onclick: async () => {
                const paise = parseRupees(food.value);
                if (paise === null) return toast("Food value must be an amount in rupees.", "error");
                const saved = await attempt(() => api.setAggregatorFoodValue(order.id, paise));
                if (saved !== undefined) {
                  toast("Food value saved");
                  reload();
                }
              },
            },
            "Save food value",
          ),
    ),
    el(
      "div",
      { class: "inline-form" },
      order.status === "received"
        ? el(
            "button",
            {
              class: "primary",
              onclick: async () => {
                const kot = await attempt(() => api.acceptAggregatorOrder(order.id));
                if (kot) await attempt(() => printKot(kot));
                if (kot !== undefined) {
                  toast("Order accepted");
                  reload();
                }
              },
            },
            "Accept and send KOT",
          )
        : null,
      NEXT_LABEL[order.status]
        ? el(
            "button",
            {
              class: "primary",
              onclick: async () => {
                const updated = await attempt(() => api.advanceAggregatorOrder(order.id));
                if (updated) {
                  toast(updated.status === "delivered" ? "Sale recorded" : STATUS_LABEL[updated.status]);
                  reload();
                }
              },
            },
            NEXT_LABEL[order.status],
          )
        : null,
      closed
        ? null
        : reason,
      closed
        ? null
        : el(
            "button",
            {
              onclick: async () => {
                const saved = await attempt(() => api.cancelAggregatorOrder(order.id, reason.value));
                if (saved !== undefined) {
                  toast("Order cancelled");
                  reload();
                }
              },
            },
            "Cancel",
          ),
    ),
  );
}

function mappingCard(channels, mappings, menu, reload) {
  const channel = el(
    "select",
    {},
    channels.map((item) => el("option", { value: item.code }, item.label)),
  );
  const externalId = el("input", { type: "text", placeholder: "Aggregator item id" });
  const externalName = el("input", { type: "text", placeholder: "Name on the aggregator" });
  const item = el(
    "select",
    {},
    menu.map((entry) => el("option", { value: String(entry.id) }, entry.name)),
  );
  return el(
    "section",
    { class: "settings-form" },
    el("h3", {}, "Menu mapping"),
    el(
      "p",
      { class: "muted" },
      "Map an aggregator item to a menu item. The kitchen ticket then uses the menu name. The price stays the aggregator price.",
    ),
    el("div", { class: "inline-form" }, channel, externalId, externalName, item),
    el(
      "button",
      {
        onclick: async () => {
          const saved = await attempt(() =>
            api.saveMenuMapping(channel.value, externalId.value, externalName.value, Number(item.value)),
          );
          if (saved !== undefined) {
            toast("Mapping saved");
            reload();
          }
        },
      },
      "Save mapping",
    ),
    mappings.length === 0
      ? el("p", { class: "muted" }, "No items mapped yet.")
      : el(
          "table",
          { class: "list" },
          el(
            "tbody",
            {},
            mappings.map((mapping) =>
              el(
                "tr",
                {},
                el("td", {}, mapping.channel),
                el("td", {}, mapping.external_id),
                el("td", {}, mapping.external_name || "—"),
                el("td", {}, mapping.menu_item_name),
                el(
                  "td",
                  {},
                  el(
                    "button",
                    {
                      onclick: async () => {
                        const saved = await attempt(() => api.deleteMenuMapping(mapping.id));
                        if (saved !== undefined) reload();
                      },
                    },
                    "Remove",
                  ),
                ),
              ),
            ),
          ),
        ),
  );
}

function channelCard(channels, reload) {
  const label = el("input", { type: "text", placeholder: "Another channel" });
  return el(
    "section",
    { class: "settings-form" },
    el("h3", {}, "Channels"),
    channels.map((channel) =>
      el(
        "label",
        { class: "toggle" },
        el("input", {
          type: "checkbox",
          checked: channel.enabled,
          onchange: async (event) => {
            const saved = await attempt(() =>
              api.setAggregatorChannelEnabled(channel.code, event.target.checked),
            );
            if (saved !== undefined) reload();
          },
        }),
        channel.label,
      ),
    ),
    el("div", { class: "inline-form" }, label, el(
      "button",
      {
        onclick: async () => {
          const saved = await attempt(() => api.addAggregatorChannel(label.value));
          if (saved) {
            toast("Channel added");
            reload();
          }
        },
      },
      "Add channel",
    )),
  );
}
