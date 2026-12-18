// Nota (receipt, DOC-01): D-021, D-023, D-034, SR-10, SR-24.
#import "common.typ": *
#show: doc

#title(t.nota_title)
#v(0.6em)
#fields(
  (t.nota_number, data.number),
  (t.patient_no, pt.no),
  (t.patient_name, pt.name),
  (t.date, data.date),
)
#v(0.8em)

#table(
  columns: (auto, 1fr, auto, auto, auto),
  stroke: 0.4pt,
  inset: 5pt,
  align: (right, left, right, right, right),
  table.header(
    [*#t.line_no*], [*#t.line_description*], [*#t.line_qty*], [*#t.line_price*], [*#t.line_amount*],
  ),
  ..c.lines.map(l => (
    str(l.no),
    w(l.description),
    str(l.qty),
    if l.bpjs { [–] } else { l.unit_price },
    if l.bpjs { emph(t.bpjs_covered) } else { l.total },
  )).flatten(),
)

#align(right, grid(
  columns: (auto, auto),
  column-gutter: 1.5em,
  row-gutter: 0.6em,
  align: (left, right),
  t.subtotal, c.subtotal,
  ..if c.discount != none {
    ([#t.discount #c.discount.label], [− #c.discount.amount])
  },
  strong(t.total), strong(c.total),
  ..c.payments.map(p => ([#t.payment #p.date (#p.method)], [− #p.amount])).flatten(),
  strong(t.balance_due), strong(c.due),
))

#if c.aftercare.len() > 0 {
  v(0.6em)
  [*#t.aftercare*]
  list(..c.aftercare.map(a => w(a)))
}
#if c.tips != "" {
  v(0.4em)
  [*#t.tips*]
  block(w(c.tips))
}
#v(0.8em)
#align(center, emph(t.closing))
#v(0.6em)
#signature()
