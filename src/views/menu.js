import { access } from "../access.js";
import { api } from "../api.js";
import { formatPaise, paiseToInput, parseRupees } from "../money.js";
import { attempt, el, fill, toast } from "../ui.js";

export async function renderMenu(app) {
  const data = await attempt(async () => {
    const [categories, items, stations] = await Promise.all([
      api.listCategories(),
      api.listMenuItems(false),
      access.has("printing") ? api.listKitchenStations() : [],
    ]);
    return { categories, items, stations };
  });
  if (!data) return;
  const { categories, items, stations } = data;
  let editingItemId = null;
  let editingCategoryId = null;

  const body = el("div", { class: "menu-admin" });

  function categorySelect(selectedId) {
    return el(
      "select",
      { "aria-label": "Category" },
      categories.map((c) => el("option", { value: String(c.id), selected: c.id === selectedId }, c.name)),
    );
  }

  function itemRow(item) {
    if (editingItemId === item.id) {
      const name = el("input", { type: "text", value: item.name, "aria-label": "Item name" });
      const price = el("input", {
        type: "text",
        inputmode: "decimal",
        value: paiseToInput(item.price_paise),
        "aria-label": "Price",
      });
      const category = categorySelect(item.category_id);
      return el(
        "tr",
        {},
        el("td", {}, name),
        el("td", {}, category),
        el("td", { class: "num" }, price),
        el("td", {}),
        el(
          "td",
          { class: "actions" },
          el(
            "button",
            {
              class: "small primary",
              onclick: async () => {
                const paise = parseRupees(price.value);
                if (paise === null) return toast("Enter a valid price, e.g. 120 or 99.50", "error");
                const done = await attempt(() =>
                  api.updateMenuItem(item.id, Number(category.value), name.value, paise, item.active),
                );
                if (done !== undefined) renderMenu(app);
              },
            },
            "Save",
          ),
          el(
            "button",
            {
              class: "small ghost",
              onclick: () => {
                editingItemId = null;
                draw();
              },
            },
            "Cancel",
          ),
        ),
      );
    }
    return el(
      "tr",
      { class: item.active ? "" : "inactive-row" },
      el("td", {}, item.name),
      el("td", {}, item.category_name),
      el("td", { class: "num" }, formatPaise(item.price_paise)),
      el(
        "td",
        {},
        el(
          "label",
          { class: "toggle" },
          el("input", {
            type: "checkbox",
            checked: item.active,
            onchange: async (e) => {
              const done = await attempt(() =>
                api.updateMenuItem(item.id, item.category_id, item.name, item.price_paise, e.target.checked),
              );
              if (done !== undefined) renderMenu(app);
            },
          }),
          item.active ? "Active" : "Inactive",
        ),
      ),
      el(
        "td",
        { class: "actions" },
        el(
          "button",
          {
            class: "small ghost",
            onclick: () => {
              editingItemId = item.id;
              draw();
            },
          },
          "Edit",
        ),
      ),
    );
  }

  function categoryHeading(category) {
    if (editingCategoryId === category.id) {
      const name = el("input", { type: "text", value: category.name, "aria-label": "Category name" });
      return el(
        "form",
        {
          class: "inline-form",
          onsubmit: async (e) => {
            e.preventDefault();
            const done = await attempt(() => api.renameCategory(category.id, name.value));
            if (done !== undefined) renderMenu(app);
          },
        },
        name,
        el("button", { class: "small primary", type: "submit" }, "Save"),
        el(
          "button",
          {
            class: "small ghost",
            type: "button",
            onclick: () => {
              editingCategoryId = null;
              draw();
            },
          },
          "Cancel",
        ),
      );
    }
    return el(
      "div",
      { class: "category-head" },
      el("h3", {}, category.name),
      el(
        "button",
        {
          class: "small ghost",
          onclick: () => {
            editingCategoryId = category.id;
            draw();
          },
        },
        "Rename",
      ),
      stationSelect(category),
    );
  }

  function stationSelect(category) {
    const choices = stations.filter((s) => s.active || s.id === category.kitchen_station_id);
    if (!choices.length) return null;
    return el(
      "label",
      { class: "station-pick muted" },
      "KOT station",
      el(
        "select",
        {
          onchange: async (e) => {
            const id = e.target.value ? Number(e.target.value) : null;
            const done = await attempt(() => api.setCategoryStation(category.id, id));
            if (done === undefined) return;
            category.kitchen_station_id = id;
            toast(`KOT station saved for ${category.name}`);
          },
        },
        el("option", { value: "", selected: !category.kitchen_station_id }, "Default KOT printer"),
        choices.map((s) =>
          el(
            "option",
            { value: String(s.id), selected: s.id === category.kitchen_station_id },
            s.active ? s.name : `${s.name} (off)`,
          ),
        ),
      ),
    );
  }

  function draw() {
    if (categories.length === 0) {
      body.replaceChildren(el("p", { class: "muted" }, "Add a category first, then add items to it."));
      return;
    }
    body.replaceChildren(
      ...categories.map((category) => {
        const categoryItems = items.filter((i) => i.category_id === category.id);
        return el(
          "section",
          { class: "category" },
          categoryHeading(category),
          categoryItems.length === 0
            ? el("p", { class: "muted" }, "No items in this category.")
            : el(
                "table",
                { class: "list" },
                el(
                  "thead",
                  {},
                  el(
                    "tr",
                    {},
                    el("th", {}, "Item"),
                    el("th", {}, "Category"),
                    el("th", { class: "num" }, "Price"),
                    el("th", {}, "Status"),
                    el("th", {}),
                  ),
                ),
                el("tbody", {}, categoryItems.map(itemRow)),
              ),
        );
      }),
    );
  }

  const categoryName = el("input", { type: "text", placeholder: "New category, e.g. Starters" });
  const itemCategory = categorySelect(categories[0]?.id);
  const itemName = el("input", { type: "text", placeholder: "Item name" });
  const itemPrice = el("input", { type: "text", inputmode: "decimal", placeholder: "Price ₹" });

  fill(
    app.panel,
    el("div", { class: "view-header" }, el("h2", {}, "Menu")),
    el(
      "p",
      { class: "muted" },
      "Changing a price affects new orders only. Items already ordered keep their original price.",
    ),
    el(
      "form",
      {
        class: "inline-form",
        onsubmit: async (e) => {
          e.preventDefault();
          const id = await attempt(() => api.addCategory(categoryName.value));
          if (id) renderMenu(app);
        },
      },
      categoryName,
      el("button", { type: "submit" }, "Add category"),
    ),
    categories.length
      ? el(
          "form",
          {
            class: "inline-form",
            onsubmit: async (e) => {
              e.preventDefault();
              const paise = parseRupees(itemPrice.value);
              if (paise === null) return toast("Enter a valid price, e.g. 120 or 99.50", "error");
              const id = await attempt(() =>
                api.addMenuItem(Number(itemCategory.value), itemName.value, paise),
              );
              if (id) {
                toast(`${itemName.value.trim()} added`);
                renderMenu(app);
              }
            },
          },
          itemCategory,
          itemName,
          itemPrice,
          el("button", { type: "submit" }, "Add item"),
        )
      : null,
    body,
  );
  draw();
}
