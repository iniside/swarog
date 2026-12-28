# Ordering many products at once: by code and from a price table
Version: 1

Priority: next
Area: store

## Context

Owner, 2026-12-24: "I możemy zrobić kolejne", roadmap items one after another; the function working in the monolith and the contract borders kept are what matters now. This takes SWG-619 and the catalogue of SWG-623. The owner told us to go from one roadmap item to the next without waiting, and did not see this plan before the work started; see **Chosen without the owner**.

Outcome: a customer who buys for a company pastes a list of product codes and quantities, sees at once what each line is, what is missing and what it costs the company, and puts the good lines in the cart. A table of all products with their codes, stock, company prices and quantity breaks does the same without a list.

Excluded: invoices (SWG-621), approvals (SWG-620), terms (SWG-622), reading a file (a spreadsheet is pasted), saved lists, a guess for a mistyped code, products of partners.

### What exists

- `store.products` holds `external_ref`, the code the ERP gave, unique within its source; the public product answers it already. No call finds a product by it.
- `list_families` pages through families with search, category and stock; `family_cards` answers cards of up to 50 products; `company_prices` answers the prices and breaks of a company for up to 100 products; the quote of a company prices a cart of up to 50 lines of up to 1,000 pieces.
- The live shop has the choice of a company in the header, the company page and one cart in the browser. The mockup has both pages under /b2b with sample data.

## Decisions

- **D0 Only a new call, new optional fields and a new index.** No table changes.
- **D1 Looking up codes.** `store` gets one public read: up to 50 codes in, for each code the products on sale (the rule `on_sale!()`) that carry it, with product id, source, code, family, title in both languages, the options with their labels, stock, currency, the public gross price and, when known, the VAT rate, which a line of the cart and its check need; all of it is public on the product today. Upper and lower case of ASCII letters are the same (index and query under the "C" collation, not unique), spaces around a code do not count. A code nothing on sale carries is answered as not found, with no hint whether it was ever sold. One code can fit several products, of two sources or of one that tells upper and lower case apart; they are answered in a fixed order, at most 5, with a word that there are more. The prices of a company come only from the calls that check the buyer.
- **D2 The code on a card.** A variant of a card carries its code, its title and the labels of its options as optional fields; an older service leaves them out, and the page then shows no code and the name of the family.
- **D3 The bulk order page.** The customer pastes lines of a code and then a quantity; a first line of headings is skipped. A line with a tab, a semicolon or a bar is split only there. In any other line the last word is the quantity and the rest is the code, with a comma before the quantity left out, because a code may hold spaces and commas. A quantity in front of the code is not guessed: such a line is an unknown code, and the hint shows the right order. Each line says one of: ready, unknown code, no quantity, wrong quantity, less in stock than asked with how much, sold out, the same product as an earlier line (added to it), more than one product under the code with a choice, cannot be ordered for a company (no VAT rate), cannot go with the rest (another source or currency than the cart or the earlier ready lines), no room in the cart. Only lines that pass all of it are quoted, so one bad line never takes the total from the others. What is in the cart already counts against the stock and the limits of the cart: 50 lines, 1,000 pieces of a line. A list holds at most 500 lines; its codes are read in parts of 50, one after another, a moment after the typing stops, and the page says that the cart takes 50.
  The total and the prices of the ready lines come from the quote of the company, never from the page's own arithmetic; lines the quote cannot take are told there. The page says that the total is for this list alone, and that with what is in the cart a break or the buyer's limit can come out differently. Adding puts only the ready lines in the cart and leaves the others in the box.
- **D4 The price table.** One row per variant with code, name, options, stock, net price of the company, breaks and a quantity; search, category and only in stock as in the shop's list, further pages on demand. The shop's search does not know codes, so the text typed is also asked as a code (D1) and its product stands first, whatever the filters say; the public search stays as it is. A product that cannot be ordered for a company says so in its row. A switch shows gross prices. The prices come from `company_prices` in parts of 100. Quantities typed stay while the customer searches further, and one button adds all of them, saying which were refused and why.
- **D5 Who sees the pages.** Both stand in the company's part of the account, for a person who may order for a company, and always use the company chosen in the header, as the cart does. Somebody who has "for me" chosen is offered their companies there. A link from the page of a company chooses that company first and shows only when the role there may buy. An accountant and a private customer see no way there; by the address they read what the page is for. After a change of the company, sign-out or a change of account nothing of the earlier company's prices or list stays.
- **D6 Summary.** The company page starts with links to both pages and to the orders.

### Chosen without the owner

Both pages belong to companies only, as in the mockup. They live under the account and not under a separate /b2b. Case of a code does not matter. No guess for a mistyped code, which the mockup makes: the shop does not hold all codes in the browser. A list is cut at 500 lines. SWG-623 stays open for invoices and approvals.

## Invariants

1. No answer of the lookup tells the price of a company, a company or a product that is not on sale.
2. Every amount on both pages is one the service answered for this company.
3. Nothing gets into the cart that the customer did not see as ready.
4. A private customer's shop is as before.

## Steps

### Step 1 (SWG-971): Codes in `store` [core-implementer, opus, medium]

D0, D1 and D2: the call, the index, the optional code on a card's variant, the dev storefront role, the key list in `docs/reference/shop.md`, the conformance policy, the input-fields golden and `STORE_READS_EXCLUDED`. Tests: case and spaces, a code of two sources and one of a single source in two spellings, more than 5 products, one that is retired, switched off or a delivery service, a before-release product, a product without a VAT rate, a variant without options, 50 and 51 codes, repeated, empty and over-long codes, the plan of the query using the index.

Done when the `store`, `storeapi` and `apikeys` tests that cover it, `conformancecheck` and `archcheck` pass.

### Step 2 (SWG-972): Reading a list [core-implementer, opus, medium]

The part of D3 without a page: reading the text, the client of the lookup in parts, the state of each line against the cart and the earlier lines, and adding many lines to the cart. After step 1. Tests: every state, a product without a VAT rate that leaves the total to the others, separators, a code with spaces and one of digits, headings, repeats, two sources and currencies, stock and cart limits, more than 50 codes and more than 500 lines.

Done when typecheck, `npm test` and both builds pass.

### Step 2b (SWG-973): The bulk order page [core-implementer, opus, high]

The page of D3 with D5. After step 2. Tests: a list changed while an answer is on its way, choices, a refused quote, an older service, "for me" chosen, an accountant, sign-out and change of company, texts in both languages. The mockup gets the states it lacks and loses the guess.

Done when typecheck, `npm test` and both builds pass.

### Step 3 (SWG-974): The price table [core-implementer, opus, high]

The table of D4 with company prices, breaks, search and pages, still without quantities. After step 2b. Tests: pages, search by code, prices in parts, a product without a VAT rate, a late answer of another company, an older service without codes.

Done when typecheck, `npm test` and both builds pass.

### Step 3b (SWG-975): Ordering from the table and the summary [core-implementer, opus, medium]

Quantities and adding of D4, and D6. After step 3. Tests: quantities kept over a search, refused rows, links from the page of another company than the chosen one, sign-out and change of company.

Done when typecheck, `npm test` and both builds pass, and on the local monolith a pasted list with every kind of line and rows of the table are followed into a paid order in the browser.

### Step 4 (SWG-976): Split proof and goldens [test-author, opus, medium]

A `splitproof` check of the lookup through gateway-svc and the goldens for this plan. Part of the owner's next shared test run.

Done when splitproof and the full verify are green.
