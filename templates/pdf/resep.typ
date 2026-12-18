// Resep (prescription, DOC-02): D-022, D-085, SR-15. Lines continue on the next page.
#import "common.typ": *
#show: doc

#grid(
  columns: (1fr, 1fr),
  [#t.number: #data.number],
  align(right, w(data.place_date)),
)
#v(1em)

#for l in c.lines {
  block(breakable: false, below: 1.1em, grid(
    columns: (2.4em, 1fr, auto),
    row-gutter: 0.5em,
    column-gutter: 0.6em,
    text(13pt, weight: "bold", "R/"), w(l.drug), [#t.rx_qty #l.qty],
    [], w(l.signa), [],
  ))
}

#if c.in_house {
  v(0.3em)
  emph(t.rx_in_house)
}
#v(1em)
#block(breakable: false)[
  #line(length: 100%, stroke: 0.4pt)
  #grid(
    columns: (auto, auto, 1fr, auto, auto, auto),
    column-gutter: 0.5em,
    row-gutter: 0.6em,
    t.rx_pro, ":", w(pt.name), t.patient_no, ":", pt.no,
    t.address, ":", w(pt.address), t.age, ":", pt.age,
  )
  #v(0.6em)
  #text(9.5pt, emph(t.rx_no_substitution))
]
#v(0.6em)
#signature()
