// IRQ domains, as far as USB network drivers use them for the interrupt of their own PHY (smsc95xx, lan78xx): the
// numbers are made up and nothing raises them but the driver itself. The layer polls its PHYs, so no handler of a
// PHY driver waits behind them.
#include <linux/module.h>
#include <linux/irq.h>
#include <linux/irqdomain.h>
#include <linux/slab.h>
#include "derp.h"

#ifdef CONFIG_IRQ_DOMAIN

#define MAPPINGS 64
#define FIRST 4096		// above every number a PCI device gets

static struct mapping {
	struct irq_domain *domain;
	irq_hw_number_t hwirq;
	struct irq_desc desc;
} mappings[MAPPINGS];

static struct mapping *of_virq(unsigned int virq)
{
	if (virq < FIRST || virq >= FIRST + MAPPINGS || !mappings[virq - FIRST].domain)
		return NULL;
	return &mappings[virq - FIRST];
}

static struct mapping *of_hwirq(const struct irq_domain *domain, irq_hw_number_t hwirq)
{
	for (int i = 0; i < MAPPINGS; i++)
		if (domain && mappings[i].domain == domain && mappings[i].hwirq == hwirq)
			return &mappings[i];
	return NULL;
}

struct fwnode_handle *__irq_domain_alloc_fwnode(unsigned int type, int id, const char *name, phys_addr_t *pa)
{
	return kzalloc(sizeof(struct fwnode_handle), GFP_KERNEL);
}

void irq_domain_free_fwnode(struct fwnode_handle *fwnode)
{
	kfree(fwnode);
}

const struct irq_domain_ops irq_domain_simple_ops = { };

static struct irq_domain *create(struct fwnode_handle *fwnode, const struct irq_domain_ops *ops, void *host_data)
{
	struct irq_domain *domain = kzalloc(sizeof(*domain), GFP_KERNEL);

	if (domain) {
		domain->fwnode = fwnode;
		domain->ops = ops;
		domain->host_data = host_data;
	}
	return domain;
}

struct irq_domain *irq_domain_instantiate(const struct irq_domain_info *info)
{
	struct irq_domain *domain = create(info->fwnode, info->ops, info->host_data);

	return domain ? domain : ERR_PTR(-ENOMEM);
}

struct irq_domain *irq_domain_create_simple(struct fwnode_handle *fwnode, unsigned int size, unsigned int first_irq,
					    const struct irq_domain_ops *ops, void *host_data)
{
	return create(fwnode, ops, host_data);
}

unsigned int irq_create_mapping_affinity(struct irq_domain *domain, irq_hw_number_t hwirq,
					 const struct irq_affinity_desc *affinity)
{
	struct mapping *mapping = of_hwirq(domain, hwirq);

	if (mapping)
		return FIRST + (mapping - mappings);
	for (int i = 0; domain && i < MAPPINGS; i++)
		if (!mappings[i].domain) {
			mapping = &mappings[i];
			memset(mapping, 0, sizeof(*mapping));
			mapping->domain = domain;
			mapping->hwirq = hwirq;
			mapping->desc.irq_data.irq = FIRST + i;
			mapping->desc.irq_data.hwirq = hwirq;
			mapping->desc.irq_data.domain = domain;
			mapping->desc.irq_data.common = &mapping->desc.irq_common_data;
			if (domain->ops->map && domain->ops->map(domain, FIRST + i, hwirq)) {
				mapping->domain = NULL;
				return 0;
			}
			return FIRST + i;
		}
	return 0;
}

void irq_dispose_mapping(unsigned int virq)
{
	struct mapping *mapping = of_virq(virq);

	if (!mapping)
		return;
	if (mapping->domain->ops->unmap)
		mapping->domain->ops->unmap(mapping->domain, virq);
	mapping->domain = NULL;
}

void irq_domain_remove(struct irq_domain *domain)
{
	for (int i = 0; i < MAPPINGS; i++)
		if (mappings[i].domain == domain)
			mappings[i].domain = NULL;
	kfree(domain);
}

struct irq_desc *__irq_resolve_mapping(struct irq_domain *domain, irq_hw_number_t hwirq, unsigned int *virq)
{
	struct mapping *mapping = of_hwirq(domain, hwirq);

	if (!mapping)
		return NULL;
	if (virq)
		*virq = FIRST + (mapping - mappings);
	return &mapping->desc;
}

// ---- the chip and the handler of a number
// numbers a driver takes for an interrupt it hands on itself: no domain, the same places
static struct irq_domain handed_on;

int __irq_alloc_descs(int irq, unsigned int from, unsigned int count, int node, struct module *owner,
		      const struct irq_affinity_desc *affinity)
{
	unsigned int first, i;

	if (irq >= 0 || !count || count > MAPPINGS)
		return -EINVAL;
	for (first = 0; first + count <= MAPPINGS; first++) {
		for (i = 0; i < count && !mappings[first + i].domain; i++)
			;
		if (i < count)
			continue;
		for (i = 0; i < count; i++) {
			mappings[first + i].domain = &handed_on;
			mappings[first + i].hwirq = first + i;
			memset(&mappings[first + i].desc, 0, sizeof(mappings[0].desc));
		}
		return FIRST + first;
	}
	return -ENOSPC;
}

void irq_free_descs(unsigned int from, unsigned int count)
{
	for (; count--; from++)
		if (of_virq(from) && of_virq(from)->domain == &handed_on)
			of_virq(from)->domain = NULL;
}

int irq_set_chip_data(unsigned int virq, void *data)
{
	struct mapping *mapping = of_virq(virq);

	if (!mapping)
		return -EINVAL;
	mapping->desc.irq_data.chip_data = data;
	return 0;
}

void irq_set_chip_and_handler_name(unsigned int virq, const struct irq_chip *chip, irq_flow_handler_t handle,
				   const char *name)
{
	struct mapping *mapping = of_virq(virq);

	if (!mapping)
		return;
	mapping->desc.irq_data.chip = (struct irq_chip *)chip;
	mapping->desc.handle_irq = handle;
	mapping->desc.name = name;
}

struct irq_chip dummy_irq_chip = { .name = "dummy" };

// no handler is ever registered for these numbers
void handle_simple_irq(struct irq_desc *desc) { }

static int handle(struct mapping *mapping)
{
	if (!mapping)
		return -EINVAL;
	if (mapping->desc.handle_irq)
		mapping->desc.handle_irq(&mapping->desc);
	return 0;
}

int generic_handle_domain_irq(struct irq_domain *domain, unsigned int hwirq)
{
	return handle(of_hwirq(domain, hwirq));
}

int generic_handle_irq(unsigned int virq)
{
	return handle(of_virq(virq));
}

int generic_handle_irq_safe(unsigned int virq)
{
	return handle(of_virq(virq));
}

#endif
