// Gives each cell of a Markdown table the title of its column (`data-label`).
// On a phone, src/styles/custom.css shows a row as a card, with these labels.
const cells = (row) => row.children.filter((node) => node.tagName === 'th' || node.tagName === 'td');
const rows = (table, section) =>
	table.children
		.filter((node) => node.tagName === section)
		.flatMap((node) => node.children.filter((child) => child.tagName === 'tr'));

export const tableLabels = {
	name: 'table-labels',
	element: {
		filter: ['table'],
		visit(table, ctx) {
			const labels = rows(table, 'thead').flatMap(cells).map((cell) => ctx.textContent(cell).trim());
			for (const row of rows(table, 'tbody')) {
				for (const [index, cell] of cells(row).entries()) {
					if (index > 0 && labels[index]) ctx.setProperty(cell, 'data-label', labels[index]);
				}
			}
		},
	},
};
