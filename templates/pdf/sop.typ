// Operational SOPs (OPS-06, D-088): numbered sections of paragraphs, bullet items and
// tables, signed by the facility head. All text comes from the snapshot.
#import "common.typ": *
#show: doc

#title(w(c.title))
#v(0.8em)
#for (i, s) in c.sections.enumerate() [
  #block(sticky: true, text(weight: "bold")[#(i + 1). #w(s.heading)])
  #for p in s.paras [
    #par(justify: true)[#w(p)]
  ]
  #if s.items.len() > 0 {
    list(..s.items.map(x => par(justify: true)[#w(x)]))
  }
  #if s.table != none {
    let tb = s.table
    table(
      columns: tb.widths.map(x => x * 1fr),
      inset: 5pt,
      stroke: 0.5pt,
      table.header(..tb.header.map(h => text(weight: "bold", w(h)))),
      ..tb.rows.flatten().map(x => [#w(x)]),
    )
  }
  #v(0.5em)
]
#v(1em)
#block(breakable: false, width: 100%, align(right, block(width: 7.5cm, align(center)[
  #w(data.place_date) \
  #w(t.set_by)
  #v(2.2cm)
  #underline(text(weight: "bold", w(lh.dentist_name)))
])))
