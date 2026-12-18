// Blank paper record form for outages (D-042): filled in by hand while the app is
// unreachable, entered later as a late entry. One A4 page.
#import "common.typ": *
#show: doc
#set text(10pt)

#let blank = box(width: 1fr, repeat[.])
#let fill-in(label) = [#label: #blank]
#let area(label, height) = block(width: 100%, breakable: false)[
  #text(weight: "bold", label)
  #v(-0.4em)
  #rect(width: 100%, height: height, stroke: 0.5pt)
]

#title(w(c.title))
#align(center, text(8.5pt, style: "italic", w(c.note)))
#v(0.2em)
#let f = c.fields
#grid(
  columns: (1fr, 1fr),
  column-gutter: 1.2em,
  row-gutter: 0.75em,
  fill-in(f.at(0)), fill-in(f.at(1)),
  fill-in(f.at(2)), fill-in(f.at(3)),
  fill-in(f.at(4)), fill-in(f.at(5)),
  grid.cell(colspan: 2, fill-in(f.at(6))),
  fill-in(f.at(7)), fill-in(f.at(8)),
)
#v(0.3em)
#area(c.sections.at(0), 1.3cm)
#grid(
  columns: (1fr, 1fr),
  column-gutter: 1em,
  area(c.sections.at(1), 1.2cm),
  area(c.sections.at(2), 1.2cm),
)

// Odontogram: FDI numbers over empty boxes; primary teeth above and below.
#let tooth(n) = align(center)[
  #text(7.5pt, str(n))
  #v(-0.6em)
  #box(width: 0.75cm, height: 0.55cm, stroke: 0.5pt)
]
#let row(left, right, pad) = (
  ..range(pad).map(_ => []),
  ..left.map(tooth),
  ..right.map(tooth),
  ..range(pad).map(_ => []),
)
#text(weight: "bold", c.odontogram)
#v(-0.3em)
#grid(
  columns: (1fr,) * 16,
  row-gutter: 0.15em,
  ..row((55, 54, 53, 52, 51), (61, 62, 63, 64, 65), 3),
  ..row((18, 17, 16, 15, 14, 13, 12, 11), (21, 22, 23, 24, 25, 26, 27, 28), 0),
  ..row((48, 47, 46, 45, 44, 43, 42, 41), (31, 32, 33, 34, 35, 36, 37, 38), 0),
  ..row((85, 84, 83, 82, 81), (71, 72, 73, 74, 75), 3),
)
#v(0.2em)
#grid(
  columns: (1fr, 1fr),
  column-gutter: 1em,
  row-gutter: 0.4em,
  area(c.diagnosis, 1.3cm),
  area(c.procedures, 1.3cm),
  area(c.prescription, 1.3cm),
  area(c.plan, 1.3cm),
)
#v(0.3em)
#grid(
  columns: (1fr, 8.5cm),
  column-gutter: 1em,
  align(bottom, text(8.5pt, w(c.entered))),
  align(center)[
    #w(c.dentist)
    #v(1.3cm)
    #underline(text(weight: "bold", w(lh.dentist_name)))
  ],
)
