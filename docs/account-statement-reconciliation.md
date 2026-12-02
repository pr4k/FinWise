# Account statements for reconciliation

FinWise accepts the supplied August 2026 bank XLSX layout as a **bank statement** source. It finds the table headed `Date | Value Date | Particulars | Tran Type | Cheque Details | Withdrawals | Deposits | Balance | Dr/Cr`, skips the cover, opening balance, totals and footer rows, and reads the 27 dated movements. Withdrawals become negative account movements; deposits become positive. It verifies each adjacent running balance and flags a discontinuity for review. The opening-balance row is not imported as a transaction. Source bytes remain attached to the import, while committed rows become bank observations for reconciliation, never new ledger transactions.

To upload, open **Imports**, choose **Bank statement CSV / XLSX**, and select the file. In the mapping step choose the FinWise account and date format (day/month/year for the supplied statement). Review the signed movements and statement balances, then commit. Open **Reconcile**, select the same account and month, and compare the statement evidence with Money Manager or manually recorded ledger entries. Accept matches only after checking the rows.

When a statement row has no ledger entry, select it and choose **Create from statement**. A debit can become an expense or an internal transfer. A credit can become income, a refund, or an internal transfer. For a transfer, select one statement row and choose the other account; the other account leg can be matched in its own review. Refunds reduce net spending, while internal transfers affect both account balances without counting as income or spending.

For a simple CSV you can prepare yourself, use **Imports → Download sample bank statement CSV** in the frontend, or use UTF-8 with a header like:

```csv
Date,Description,Debit,Credit,Currency,Reference,Balance
2026-08-01,Example payment,25.00,,INR,REF-1,975.00
2026-08-02,Example deposit,,100.00,INR,REF-2,1075.00
```

Use one row per statement movement and one account per file. `Date` accepts ISO `YYYY-MM-DD`, or choose the file's day/month/year or month/day/year format in mapping. Fill **exactly one** of `Debit` and `Credit` per row. `Reference` and `Balance` are optional for CSV; `Currency` may be omitted if the selected account supplies it during mapping. FinWise keeps the original file and reports source coverage as unknown unless explicitly confirmed.

Analytics compares the selected month with another chosen month using the same scope and currency. Income and spending flow charts use recorded category allocations. They show proportions but do not imply that a particular income source funded a particular expense.

To add a household member, open **Settings → Add a member**, enter the intended email, choose Member or Admin, and create an invitation link. Share the one-day link directly with that person; FinWise does not send email. They can create an account or sign in with an existing one and accept the invite. Private account access remains separate from household membership.

To correct a manually entered balance, open **Accounts**, choose **Ledger** for the account, and use **Edit** or **Remove** in **Manual balance checks**. A removed check remains visible in history but stops affecting balance projections. Account owners can use **Set known balance** or **Edit known balance** to record a balance today or on any other date. The as-of time is prefilled with the current local time. Transactions before that time are subtracted to calculate earlier balances; transactions after it are added to calculate later balances. This account field is still named `opening_balance` in the API. Known balances and checks appear by date among transactions and in the account ledger. Checks can become observed anchors; their variance is calculated from the known balance and transactions. **Reconcile → Balance differences** shows the entered amount, current computed amount, and signed difference for checks in the selected month. A nonzero difference or unknown computed balance needs review; changing a check does not create or alter a transaction.

Credit cards are listed separately from bank and cash accounts. Their balance is the total amount owed, calculated from a known starting balance and transactions. Converting an account to a card does not require a payment due amount. A statement payment due date and, optionally, its billed amount can be saved later in **Edit account**. Card payments are transfers from a bank account to the card, so they do not count as spending twice. Account owners can change an existing account type in **Edit account**. **Money Manager changes** gathers manual entries, statement-created entries and amendments. Mark an item updated after recording it in Money Manager; it leaves the pending list and remains in completed history.

Date-only transactions are placed at 10:00 AM in the account timezone. An explicit transaction timestamp overrides that assumption. On **Transactions**, use **Add balance check** to select an account and time, or **Check after** beside a transaction account to prefill one minute after its effective time.

ICICI Bank's legacy `.xls` detailed statement is also supported. Select **Bank statement CSV / XLSX / XLS** in Imports and map the statement to an account. The importer reads the transaction date, remarks, cheque number, withdrawal, deposit and INR balance columns, joins remarks wrapped onto continuation rows, and treats zero amounts on the unused side as empty. Review any flagged rows and balance discontinuities before committing. The statement remains attached as source evidence; the original file is not modified.

In **Statements**, select a bank account and expand **Daily balances and checks**, then choose **Use as balance check** for a date. The amount comes from the last listed transaction for that date. Confirm that the statement includes all transactions through the end of that date before recording it: FinWise records the check at 23:59:59 in the account timezone. The check retains the file and month as its source, becomes a displayed balance anchor, and leaves ledger transactions unchanged. A partial-day download should not be used as an end-of-day anchor.

Committed statements also show a comparison in the account ledger and transaction list for each date with a reported balance. These comparisons use the last listed transaction on each date and compare it with the calculation from the known balance. They do not change the account's balance anchor. The last day of an export may be incomplete; review it before recording it as an end-of-day balance check.

Legacy XLS bank statements with the columns `SRL NO`, `Tran Date`, `CHQNO`, `PARTICULARS`, `DR`, `CR`, and `BAL` are supported as well. Choose the statement account and day/month/year date format; debits, credits, and the reported running balances are retained as statement evidence.
