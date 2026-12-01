import { error } from '@sveltejs/kit';
import { SECTIONS } from '#lib/constants.ts';
import type { PageLoad } from './$types';

export const load: PageLoad = ({ params }) => {
	const section = SECTIONS.find((section) => section.slug === params.section);
	if (!section) error(404, `This repository has no ${params.section} page.`);
	return { section };
};
